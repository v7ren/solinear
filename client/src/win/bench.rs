//! `play --bench`: the QPC clock and the barcode read-back from a decoded NV12 picture (see `crate::bench`).
use super::decode::Picture;
use crate::bench::{self, Sample, Stages, BAR_H, CELLS, CELL_PX};
use crate::Result;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// QueryPerformanceCounter in microseconds: the one clock the pattern program and the player share (same PC).
pub fn qpc_us() -> u64 {
    let mut t = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    ticks_us(t as u64)
}

/// QPC ticks (as DWM reports them too) to microseconds.
pub fn ticks_us(ticks: u64) -> u64 {
    let mut f = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (u128::from(ticks) * 1_000_000 / f.max(1) as u128) as u64
}

/// Reads the barcode out of decoded pictures without ever waiting for the GPU: `read` queues a 2-row copy into one of
/// `RING` staging textures (after Present, in command order) and `poll` maps the finished ones with DO_NOT_WAIT a turn or
/// two later. A copy whose slot is still busy when its turn comes round again is skipped (its sample has no barcode time;
/// `skipped` counts them).
pub struct Probe {
    device: ID3D11Device,
    /// The host's desktop size the pattern was drawn on (it sits at its top-left corner).
    desktop: (u32, u32),
    ring: Vec<Slot>,
    next: usize,
    pub samples: Vec<Sample>,
    /// False when the window covers the pattern (`--fullscreen`): the barcode is still read (same cost) but its time is not used.
    pub host_stamp: bool,
    read_us: u64,
    /// Copies not made because the ring slot was still waiting to be mapped.
    pub skipped: u64,
}

const RING: usize = 3;

#[derive(Default)]
struct Slot {
    texture: Option<ID3D11Texture2D>,
    /// The sample the queued copy belongs to, and the luma column of each cell.
    pending: Option<(usize, Vec<usize>)>,
}

impl Probe {
    pub fn new(device: ID3D11Device, desktop: (u32, u32)) -> Probe {
        Probe { device, desktop, ring: (0..RING).map(|_| Slot::default()).collect(), next: 0, samples: Vec::new(), host_stamp: true, read_us: 0, skipped: 0 }
    }

    /// Mean CPU cost of `read` (its `poll` included) per sample, in microseconds.
    pub fn read_us(&self) -> f64 {
        self.read_us as f64 / self.samples.len().max(1) as f64
    }

    /// Queues the barcode copy of `pic` and stores a new sample stamped `t_decoded` carrying `st`; its barcode time arrives
    /// with a later `poll`. Returns the sample's index.
    pub fn read(&mut self, pic: &Picture, t_decoded: u64, mut st: Stages) -> Result<usize> {
        let start = qpc_us();
        self.poll(false)?;
        let (dw, dh) = (u64::from(self.desktop.0), u64::from(self.desktop.1));
        let x: Vec<usize> = (0..CELLS as u64).map(|i| ((i * u64::from(CELL_PX) + u64::from(CELL_PX) / 2) * u64::from(pic.width) / dw) as usize).collect();
        // Even row and width: the chroma plane is half size, a copy box on an NV12 texture must be even.
        let y = (u64::from(BAR_H / 2) * u64::from(pic.height) / dh) as u32 & !1;
        let right = (x[CELLS - 1] as u32 + 2).min(pic.width) & !1;
        // P010: 16-bit samples with the 10 bits on top, so the high byte is the 8-bit value the barcode cells were drawn with.
        let x: Vec<usize> = if pic.bit_depth > 8 { x.iter().map(|&i| 2 * i + 1).collect() } else { x };
        let idx = self.samples.len();
        let slot = self.next;
        self.next = (self.next + 1) % RING;
        if self.ring[slot].pending.is_some() {
            self.skipped += 1;
        } else {
            unsafe {
                let ctx = self.device.GetImmediateContext()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                pic.texture.GetDesc(&mut desc);
                let same_format = self.ring[slot].texture.as_ref().is_some_and(|t| {
                    let mut have = D3D11_TEXTURE2D_DESC::default();
                    t.GetDesc(&mut have);
                    have.Format == desc.Format
                });
                if !same_format {
                    desc = D3D11_TEXTURE2D_DESC { Width: right, Height: 2, ArraySize: 1, MipLevels: 1, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc };
                    self.device.CreateTexture2D(&desc, None, Some(&mut self.ring[slot].texture))?;
                }
                let staging = self.ring[slot].texture.as_ref().ok_or("no staging texture")?;
                let src = D3D11_BOX { left: 0, top: y, front: 0, right, bottom: y + 2, back: 1 };
                ctx.CopySubresourceRegion(staging, 0, 0, 0, 0, &pic.texture, pic.index, Some(&src));
            }
            self.ring[slot].pending = Some((idx, x));
        }
        let took = qpc_us() - start;
        self.read_us += took;
        st.readback = took as u32;
        self.samples.push(Sample { t_host: None, t_decoded, st, ..Default::default() });
        Ok(idx)
    }

    /// Maps the finished copies, oldest first, and fills in their samples. `wait` blocks until all are done (the end of a
    /// run); otherwise a copy the GPU has not finished is left for the next call.
    pub fn poll(&mut self, wait: bool) -> Result<()> {
        let n = self.ring.len();
        for k in 0..n {
            let slot = (self.next + k) % n; // oldest first
            let Some((idx, x)) = self.ring[slot].pending.take() else { continue };
            let staging = self.ring[slot].texture.clone().ok_or("no staging texture")?;
            let t = unsafe {
                let ctx = self.device.GetImmediateContext()?;
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                match ctx.Map(&staging, 0, D3D11_MAP_READ, if wait { 0 } else { D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32 }, Some(&mut m)) {
                    Ok(()) => {
                        let row = std::slice::from_raw_parts(m.pData as *const u8, m.RowPitch as usize);
                        let luma: Vec<u8> = x.iter().map(|&i| row[i]).collect();
                        ctx.Unmap(&staging, 0);
                        bench::decode(&luma)
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                        self.ring[slot].pending = Some((idx, x));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            self.samples[idx].t_host = t.filter(|_| self.host_stamp);
        }
        Ok(())
    }
}
