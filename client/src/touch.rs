//! Touch and pen to the host (SPEC input 5), without Win32: pointer events in, packets out. `win::pointer` reads WM_POINTER* and feeds `Touch::pointer`.
//!
//! NEVER RUN WITH A TOUCH SCREEN, A PEN OR A HOST. Rules, all tested here:
//! - Coordinates are normalised over the VIDEO PICTURE (the rectangle inside the window, not the window). A move or an up that is outside it is clamped to the edge.
//!   A down outside it (the black bars) is ignored together with the whole stroke: its moves and its up make nothing. A pen hovering out of the picture leaves.
//! - Every contact that went down gets exactly one up or cancel (`cancel_all` for focus loss, capture loss, the end of the stream); every hover one leave.
//! - Off (`on` false: the host did not announce pen/touch support, SPEC input 5 bit 0x01) it makes nothing at all.
//! - The wire has no pointer id for a pen: two pens at once look like one to the host. Button-only events (0x05) are not used: a button change travels with the next move.
use crate::gamepad::{CANCEL, DOWN, HOVER, HOVER_LEAVE, MOVE, UP};
use crate::input::{self, Contact};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    /// Moved: while in contact a move, else (a pen in range) a hover.
    Update,
    Up,
    Cancel,
    /// The pointer left the window or its range: a hover ends, a contact is cancelled.
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Touch,
    Pen,
    Eraser,
}

/// One pointer event in window client pixels. `pressure` is 0..1 (0 unknown), `contact` the width and height of the contact area in pixels.
#[derive(Debug, Clone, Copy)]
pub struct Pointer {
    pub id: u32,
    pub tool: Tool,
    pub phase: Phase,
    pub in_contact: bool,
    pub x: i32,
    pub y: i32,
    pub pressure: f32,
    pub contact: Option<(i32, i32)>,
    pub barrel: bool,
    pub tilt: Option<(i32, i32)>,
    pub rotation: Option<u32>,
}

/// left, top, right, bottom (right and bottom excluded) of the picture in client pixels.
pub type Rect = (i32, i32, i32, i32);

#[derive(Debug, Clone, Copy)]
struct Held {
    id: u32,
    tool: Tool,
    contact: bool,
}

#[derive(Default)]
pub struct Touch {
    /// The host announced pen and touch support.
    pub on: bool,
    held: Vec<Held>,
    /// Contacts that began outside the picture: nothing of them is sent.
    skipped: Vec<u32>,
}

impl Touch {
    pub const fn new() -> Touch {
        Touch { on: false, held: Vec::new(), skipped: Vec::new() }
    }

    /// What the pointer events of this frame make. `rect` is the picture inside the window; an empty one makes nothing.
    pub fn pointer(&mut self, p: &Pointer, rect: Rect, out: &mut Vec<Vec<u8>>) {
        let (w, h) = (rect.2 - rect.0, rect.3 - rect.1);
        if !self.on || w <= 0 || h <= 0 || (p.tool == Tool::Touch && p.phase == Phase::Update && !p.in_contact) {
            return;
        }
        let inside = (rect.0..rect.2).contains(&p.x) && (rect.1..rect.3).contains(&p.y);
        let norm = |v: i32, from: i32, len: i32| ((v - from) as f32 / (len - 1).max(1) as f32).clamp(0.0, 1.0);
        let area = p.contact.map_or((0.0, 0.0), |(cw, ch)| {
            let (a, b) = (cw as f32 / w as f32, ch as f32 / h as f32);
            (a.max(b), a.min(b))
        });
        let c = Contact { x: norm(p.x, rect.0, w), y: norm(p.y, rect.1, h), pressure: p.pressure.clamp(0.0, 1.0), major: area.0, minor: area.1 };
        let at = self.held.iter().position(|k| k.id == p.id);
        let skip = self.skipped.contains(&p.id);
        match p.phase {
            Phase::Down => {
                if skip || at.is_some_and(|i| self.held[i].contact) {
                    return;
                }
                if !inside {
                    self.skipped.push(p.id);
                    return;
                }
                self.hold(p, true);
                emit(DOWN, p, &c, out);
            }
            Phase::Update if skip => {}
            Phase::Update if p.in_contact => {
                if at.is_some_and(|i| self.held[i].contact) {
                    emit(MOVE, p, &c, out);
                }
            }
            // A pen in range without touching (a touch never gets here).
            Phase::Update => {
                if at.is_some_and(|i| self.held[i].contact) {
                    return;
                }
                if inside {
                    self.hold(p, false);
                    emit(HOVER, p, &Contact { pressure: 0.0, ..c }, out);
                } else if let Some(i) = at {
                    self.held.remove(i);
                    emit(HOVER_LEAVE, p, &c, out);
                }
            }
            Phase::Up | Phase::Cancel | Phase::Leave => {
                self.skipped.retain(|&s| s != p.id);
                let Some(i) = at else { return };
                let k = self.held.remove(i);
                let c = if p.phase == Phase::Up { Contact { pressure: 0.0, ..c } } else { c };
                let event = match (p.phase, k.contact) {
                    (Phase::Up, true) => UP,
                    (_, true) => CANCEL,
                    (_, false) => HOVER_LEAVE,
                };
                emit(event, &Pointer { tool: k.tool, ..*p }, &c, out);
            }
        }
    }

    fn hold(&mut self, p: &Pointer, contact: bool) {
        let k = Held { id: p.id, tool: p.tool, contact };
        match self.held.iter_mut().find(|h| h.id == p.id) {
            Some(h) => *h = k,
            None => self.held.push(k),
        }
    }

    /// One cancel for every contact and one leave for every hover still held (focus lost, capture lost, the stream ends), and the strokes outside the picture are forgotten.
    pub fn cancel_all(&mut self, out: &mut Vec<Vec<u8>>) {
        self.skipped.clear();
        for k in std::mem::take(&mut self.held) {
            let p = Pointer { id: k.id, tool: k.tool, phase: Phase::Cancel, in_contact: false, x: 0, y: 0, pressure: 0.0, contact: None, barrel: false, tilt: None, rotation: None };
            emit(if k.contact { CANCEL } else { HOVER_LEAVE }, &p, &Contact::default(), out);
        }
    }
}

/// Whether `last` is an older sample of the same stream as `p` (same kind, event, contact id or tool and buttons): only the newest is kept.
fn replaces(last: &[u8], p: &[u8]) -> bool {
    let ty = |q: &[u8]| u32::from_le_bytes(q[4..8].try_into().unwrap());
    last.len() == 36 && p.len() == 36 && ty(last) == ty(p) && matches!(p[8], MOVE | HOVER) && last[8] == p[8] && if ty(p) == input::TOUCH { last[12..16] == p[12..16] } else { last[9..11] == p[9..11] }
}

fn emit(event: u8, p: &Pointer, c: &Contact, out: &mut Vec<Vec<u8>>) {
    let rotation = p.rotation.map_or(input::ROTATION_UNKNOWN, |r| (r % 360) as u16);
    let pkt = match p.tool {
        Tool::Touch => input::touch(event, rotation, p.id, c),
        tool => {
            // Windows gives the tilt per axis; the wire has one angle from the vertical: atan(sqrt(tan(x)^2 + tan(y)^2)), 90 at most (a tilt of 90 on one axis is 90).
            let tilt = p.tilt.map_or(input::TILT_UNKNOWN, |(x, y)| {
                let (tx, ty) = (f64::from(x.clamp(-90, 90)).to_radians().tan(), f64::from(y.clamp(-90, 90)).to_radians().tan());
                tx.hypot(ty).atan().to_degrees().round().min(90.0) as u8
            });
            // The barrel button is the pen's right-click action: SPEC's secondary button (0x02).
            input::pen(event, if tool == Tool::Eraser { 2 } else { 1 }, if p.barrel { 2 } else { 0 }, rotation, tilt, c)
        }
    };
    if out.last().is_some_and(|q| replaces(q, &pkt)) {
        out.pop();
    }
    out.push(pkt);
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = (0, 0, 1001, 501); // 1000 x 500 steps: x 500 is 0.5

    fn t(id: u32, phase: Phase, x: i32, y: i32) -> Pointer {
        Pointer { id, tool: Tool::Touch, phase, in_contact: true, x, y, pressure: 0.0, contact: None, barrel: false, tilt: None, rotation: None }
    }

    fn pen(phase: Phase, in_contact: bool, x: i32, y: i32) -> Pointer {
        Pointer { id: 9, tool: Tool::Pen, in_contact, pressure: 0.5, tilt: Some((45, 45)), rotation: Some(370), barrel: true, ..t(9, phase, x, y) }
    }

    fn on() -> Touch {
        Touch { on: true, ..Default::default() }
    }

    fn run(k: &mut Touch, ps: &[Pointer]) -> Vec<Vec<u8>> {
        let mut out = vec![];
        ps.iter().for_each(|p| k.pointer(p, R, &mut out));
        out
    }

    fn f(p: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(p[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn touch_down_move_up_bytes_follow_spec() {
        let mut k = on();
        let mut d = t(7, Phase::Down, 500, 250);
        d.pressure = 0.25;
        d.contact = Some((1001, 0));
        let mut m = t(7, Phase::Update, 1000, 0);
        m.rotation = Some(90);
        let out = run(&mut k, &[d, m, t(7, Phase::Up, 1000, 0)]);
        assert_eq!(out.len(), 3);
        for p in &out {
            assert_eq!((p.len(), &p[..4], u32::from_le_bytes(p[4..8].try_into().unwrap()), p[9]), (36, &[0, 0, 0, 32][..], 0x5500_0002, 0), "size 32 big endian, type, reserved");
            assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 7);
            assert_eq!(input::channel(p), 5, "the touch channel");
        }
        let p = &out[0];
        assert_eq!((p[8], u16::from_le_bytes([p[10], p[11]])), (1, 0xFFFF), "down, rotation unknown");
        assert_eq!((f(p, 16), f(p, 20), f(p, 24)), (0.5, 0.5, 0.25));
        assert_eq!((f(p, 28), f(p, 32)), (1.0, 0.0), "major and minor, each axis over the picture's own size");
        let p = &out[1];
        assert_eq!((p[8], u16::from_le_bytes([p[10], p[11]]), f(p, 16), f(p, 20)), (3, 90, 1.0, 0.0));
        assert_eq!((out[2][8], f(&out[2], 24)), (2, 0.0), "up, no pressure");
    }

    #[test]
    fn pen_down_with_pressure_tilt_barrel_and_eraser_bytes() {
        let mut k = on();
        let out = run(&mut k, &[pen(Phase::Down, true, 1000, 500)]);
        let p = &out[0];
        assert_eq!((p.len(), &p[..4], u32::from_le_bytes(p[4..8].try_into().unwrap()), input::channel(p)), (36, &[0, 0, 0, 32][..], 0x5500_0003, 4));
        assert_eq!((p[8], p[9], p[10], p[11]), (1, 1, 2, 0), "down, pen, barrel = secondary");
        assert_eq!((f(p, 12), f(p, 16), f(p, 20)), (1.0, 1.0, 0.5));
        assert_eq!((u16::from_le_bytes([p[24], p[25]]), p[26], p[27]), (10, 55, 0), "rotation modulo 360, tilt = atan(sqrt(tan 45 squared twice)) = 54.7");
        assert_eq!((f(p, 28), f(p, 32)), (0.0, 0.0), "no contact area: unknown");
        let mut e = pen(Phase::Update, true, 10, 10);
        e.tool = Tool::Eraser;
        (e.barrel, e.tilt, e.rotation) = (false, None, None);
        let out = run(&mut k, &[e]);
        let p = &out[0];
        assert_eq!((p[8], p[9], p[10], p[26], u16::from_le_bytes([p[24], p[25]])), (3, 2, 0, 0xFF, 0xFFFF), "move, eraser, no buttons, tilt and rotation unknown");
    }

    #[test]
    fn a_pen_in_range_hovers_and_leaves_once_and_a_touch_never_hovers() {
        let mut k = on();
        let out = run(&mut k, &[pen(Phase::Update, false, 100, 100), pen(Phase::Update, false, 110, 100), pen(Phase::Leave, false, 0, 0)]);
        assert_eq!(out.iter().map(|p| p[8]).collect::<Vec<_>>(), [0, 6], "the two hovers are one, then the leave");
        assert_eq!(f(&out[0], 20), 0.0, "distance unknown");
        let mut up = t(1, Phase::Update, 5, 5);
        up.in_contact = false;
        assert!(run(&mut k, &[up]).is_empty());
        let out = run(&mut k, &[pen(Phase::Update, false, 100, 100), pen(Phase::Update, false, 5000, 100)]);
        assert_eq!(out.iter().map(|p| p[8]).collect::<Vec<_>>(), [0, 6], "hovering out of the picture leaves");
        assert!(run(&mut k, &[pen(Phase::Update, false, 5000, 100), pen(Phase::Leave, false, 0, 0)]).is_empty(), "nothing of a hover outside");
    }

    #[test]
    fn a_down_outside_the_picture_is_ignored_with_its_whole_stroke_and_a_move_out_is_clamped() {
        let mut k = on();
        assert!(run(&mut k, &[t(1, Phase::Down, -5, 10), t(1, Phase::Update, 500, 250), t(1, Phase::Up, 500, 250)]).is_empty());
        let out = run(&mut k, &[t(1, Phase::Down, 500, 250), t(1, Phase::Update, 5000, -30), t(1, Phase::Up, -9, 9999)]);
        assert_eq!(out.iter().map(|p| p[8]).collect::<Vec<_>>(), [1, 3, 2], "the next stroke of the same id is normal");
        assert_eq!((f(&out[1], 16), f(&out[1], 20)), (1.0, 0.0));
        assert_eq!((f(&out[2], 16), f(&out[2], 20)), (0.0, 1.0));
        assert!(run(&mut k, &[t(1, Phase::Update, 5, 5), t(1, Phase::Up, 5, 5), t(2, Phase::Cancel, 0, 0)]).is_empty(), "no down, no move, no up");
    }

    #[test]
    fn every_down_gets_exactly_one_up_or_cancel_and_cancel_all_clears_everything() {
        let mut k = on();
        let mut out = run(&mut k, &[t(1, Phase::Down, 10, 10), t(2, Phase::Down, 900, 400), pen(Phase::Update, false, 50, 50), t(3, Phase::Down, -1, -1)]);
        assert_eq!(out.len(), 3, "two fingers and a hovering pen; the third is outside");
        out.clear();
        k.pointer(&t(1, Phase::Up, 10, 10), R, &mut out);
        k.pointer(&t(1, Phase::Up, 10, 10), R, &mut out);
        k.pointer(&t(1, Phase::Cancel, 10, 10), R, &mut out);
        assert_eq!(out.len(), 1, "a second up or cancel of the same finger makes nothing");
        out.clear();
        k.cancel_all(&mut out);
        let kinds: Vec<_> = out.iter().map(|p| (u32::from_le_bytes(p[4..8].try_into().unwrap()), p[8])).collect();
        assert_eq!(kinds, [(0x5500_0002, 4), (0x5500_0003, 6)], "the finger is cancelled, the hovering pen leaves");
        assert_eq!(u32::from_le_bytes(out[0][12..16].try_into().unwrap()), 2);
        out.clear();
        k.cancel_all(&mut out);
        k.pointer(&t(2, Phase::Up, 900, 400), R, &mut out);
        assert!(out.is_empty(), "nothing is left to lift");
        // a stroke begun outside before the cancel is forgotten too: the id may be used again
        run(&mut k, &[t(3, Phase::Down, -1, -1)]);
        k.cancel_all(&mut out);
        assert_eq!(run(&mut k, &[t(3, Phase::Down, 1, 1)]).len(), 1);
    }

    #[test]
    fn two_fingers_are_two_ids_and_a_lost_capture_cancels_one() {
        let mut k = on();
        let out = run(&mut k, &[t(1, Phase::Down, 100, 100), t(2, Phase::Down, 200, 200), t(1, Phase::Update, 110, 100), t(2, Phase::Update, 210, 200), t(2, Phase::Cancel, 0, 0), t(1, Phase::Up, 110, 100)]);
        let id = |p: &Vec<u8>| u32::from_le_bytes(p[12..16].try_into().unwrap());
        assert_eq!(out.iter().map(|p| (id(p), p[8])).collect::<Vec<_>>(), [(1, 1), (2, 1), (1, 3), (2, 3), (2, 4), (1, 2)]);
    }

    #[test]
    fn a_newer_move_of_the_same_stream_replaces_the_older_one_only() {
        let mut k = on();
        let out = run(&mut k, &[t(1, Phase::Down, 100, 100), t(1, Phase::Update, 101, 100), t(1, Phase::Update, 102, 100), t(2, Phase::Down, 5, 5), t(2, Phase::Update, 6, 5), t(1, Phase::Update, 103, 100)]);
        assert_eq!(out.iter().map(|p| p[8]).collect::<Vec<_>>(), [1, 3, 1, 3, 3], "finger 1's two moves are one; the move of finger 1 after finger 2's is kept");
    }

    #[test]
    fn the_host_flag_gates_everything_and_a_touch_is_never_a_mouse_packet() {
        let mut off = Touch::default();
        let mut out = vec![];
        for p in [t(1, Phase::Down, 10, 10), t(1, Phase::Update, 11, 10), t(1, Phase::Up, 11, 10), pen(Phase::Update, false, 5, 5)] {
            off.pointer(&p, R, &mut out);
        }
        off.cancel_all(&mut out);
        assert!(out.is_empty(), "host without pen/touch support: nothing, and no mouse substitute");
        let mut k = on();
        let out = run(&mut k, &[t(1, Phase::Down, 10, 10), t(1, Phase::Update, 11, 10), t(1, Phase::Up, 11, 10), pen(Phase::Down, true, 5, 5), pen(Phase::Up, false, 5, 5)]);
        let mouse = [input::MOUSE_ABS, input::MOUSE_REL, input::BUTTON_DOWN, input::BUTTON_UP, input::SCROLL];
        assert!(out.iter().all(|p| !mouse.contains(&u32::from_le_bytes(p[4..8].try_into().unwrap()))));
        assert!(run(&mut k, &[t(1, Phase::Down, 1, 1)]).len() == 1 && k.on);
        let mut empty = vec![];
        on().pointer(&t(5, Phase::Down, 0, 0), (0, 0, 0, 0), &mut empty);
        assert!(empty.is_empty(), "no picture, no touch");
    }
}
