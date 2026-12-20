//! Windows.Gaming.Input RawGameController for `crate::pads`: the pads of `rawpads::kind_of`'s table that XInput does not show. Read-only: nothing is
//! ever written to a pad here, and nothing here runs unless the play loop has a `Poller` (`--no-gamepad`: no WinRT call at all).
//!
//! Thread: the play loop's thread has COM in the multithreaded apartment (Media Foundation's start, `win::mf_start`), and WinRT works from there. On a
//! thread with no COM set up (the listing test) the windows crate is believed to join the MTA itself; the test ran, which is the only evidence.
//! The system's list is filled asynchronously after the first `RawGameControllers()` of the process, so it is empty at first; the poller asks again on its 500 ms probe.
use crate::pads::{Raw, Source};
use crate::rawpads::{kind_of, layout_ok, map, Kind};
use std::hash::{Hash, Hasher};
use windows::Gaming::Input::{GameControllerSwitchPosition, RawGameController};

/// One listed pad with the arrays `GetCurrentReading` fills (allocated once per probe, which rebuilds the list; not per read).
struct Entry {
    id: u64,
    kind: Kind,
    pad: RawGameController,
    buttons: Vec<bool>,
    switches: Vec<GameControllerSwitchPosition>,
    axes: Vec<f64>,
}

#[derive(Default)]
pub struct Live {
    list: Vec<Entry>,
}

/// What `all` reports about every raw controller the system lists, ours or not (for the listing test).
#[derive(Debug)]
pub struct Info {
    pub vendor: u16,
    pub product: u16,
    pub buttons: u32,
    pub axes: u32,
    pub switches: u32,
    pub taken: bool,
    /// One reading right now: button, axis and switch numbers as the system gives them (for reading the index order by hand).
    pub at_rest: String,
}

fn reading(c: &RawGameController) -> String {
    let (Ok(b), Ok(s), Ok(a)) = (c.ButtonCount(), c.SwitchCount(), c.AxisCount()) else { return "counts unreadable".into() };
    let (mut b, mut s, mut a) = (vec![false; b.max(0) as usize], vec![GameControllerSwitchPosition::Center; s.max(0) as usize], vec![0.0; a.max(0) as usize]);
    match c.GetCurrentReading(&mut b, &mut s, &mut a) {
        Ok(_) => format!("buttons {:?}, axes {:?}, switches {:?}", b.iter().map(|&x| u8::from(x)).collect::<Vec<_>>(), a, s.iter().map(|x| x.0).collect::<Vec<_>>()),
        Err(e) => format!("read failed: {e}"),
    }
}

pub fn all() -> Vec<Info> {
    let Ok(list) = RawGameController::RawGameControllers() else { return vec![] };
    list.into_iter()
        .filter_map(|c| {
            let (vendor, product) = (c.HardwareVendorId().ok()?, c.HardwareProductId().ok()?);
            let (buttons, axes, switches) = (c.ButtonCount().ok()?, c.AxisCount().ok()?, c.SwitchCount().ok()?);
            let taken = kind_of(vendor, product).is_some() && layout_ok(usize::try_from(buttons).ok()?, usize::try_from(axes).ok()?, usize::try_from(switches).ok()?);
            Some(Info { vendor, product, buttons: buttons as u32, axes: axes as u32, switches: switches as u32, taken, at_rest: reading(&c) })
        })
        .collect()
}

impl Source for Live {
    fn xinput(&mut self, n: usize) -> Option<Raw> {
        super::pads::read(n)
    }

    /// Rebuilds the list (a pad that went is dropped, and its next `raw` is None).
    fn raw_list(&mut self) -> Vec<(u64, Kind)> {
        let found = RawGameController::RawGameControllers().ok();
        self.list.clear();
        for pad in found.into_iter().flatten() {
            let ids = (pad.HardwareVendorId(), pad.HardwareProductId(), pad.NonRoamableId());
            let (Ok(v), Ok(p), Ok(name)) = ids else { continue };
            let Some(kind) = kind_of(v, p) else { continue };
            let counts = (pad.ButtonCount(), pad.SwitchCount(), pad.AxisCount());
            let (Ok(b), Ok(s), Ok(a)) = counts else { continue };
            let (Ok(b), Ok(s), Ok(a)) = (usize::try_from(b), usize::try_from(s), usize::try_from(a)) else { continue };
            if !layout_ok(b, a, s) {
                continue; // not the layout the table describes: never guess
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            name.to_string().hash(&mut h);
            let switches = vec![GameControllerSwitchPosition::Center; s];
            self.list.push(Entry { id: h.finish(), kind, pad, buttons: vec![false; b], switches, axes: vec![0.0; a] });
        }
        self.list.iter().map(|e| (e.id, e.kind)).collect()
    }

    fn raw(&mut self, id: u64) -> Option<Raw> {
        let e = self.list.iter_mut().find(|e| e.id == id)?;
        e.pad.GetCurrentReading(&mut e.buttons, &mut e.switches, &mut e.axes).ok()?; // the timestamp is not used: the Poller compares the mapped state
        let hat = e.switches.first().map(|s| s.0);
        Some(map(e.kind, &e.buttons, &e.axes, hat.as_slice()))
    }
}
