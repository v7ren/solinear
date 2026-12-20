//! `play --bench`: when did the frame reach the display, and when was the GPU done with it. The swap chain's frame statistics
//! (`GetFrameStatistics`) are mapped to our presents by `bench::DisplayTracker`; an event query after each present says when
//! the GPU finished the video processor blit. See `DisplayTracker` for what is and is not known about the statistics.
use super::bench::{qpc_us, ticks_us};
use super::present::Window;
use crate::bench::{DisplayTracker, FrameStat, Sample, Shown};
use windows::core::HRESULT;
use windows::core::BOOL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;

/// Presents with an event query still pending (or statistics still unknown) are kept this long at most.
const GPU_PENDING_MAX: usize = 64;

#[derive(Default)]
pub struct DisplayProbe {
    tracker: DisplayTracker,
    idle: Vec<ID3D11Query>,
    pending: Vec<(ID3D11Query, usize)>,
    stats_ok: u64,
    stats_failed: u64,
    first_failure: Option<HRESULT>,
    last_present: Option<u32>,
    last_stat_count: Option<u32>,
    /// The probe's own work (calls and bookkeeping), microseconds: what `--display-stats` adds to the loop.
    spent_us: u64,
}

impl DisplayProbe {
    /// Call right after `Window::flip` returned for the picture of `sample`: records the swap chain's present number,
    /// puts an event query behind the blit (it also covers the Present call's own queued work) and looks once at it.
    pub fn presented(&mut self, w: &Window, sample: usize, samples: &mut [Sample]) {
        let t = qpc_us();
        unsafe {
            if let Ok(n) = w.swap().GetLastPresentCount() {
                self.tracker.record(n, sample);
                self.last_present = Some(n);
            }
            let (device, ctx) = w.gpu();
            let q = self.idle.pop().or_else(|| {
                let mut q = None;
                device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut q)).ok()?;
                q
            });
            if let (Some(q), true) = (q, self.pending.len() < GPU_PENDING_MAX) {
                ctx.End(&q);
                self.pending.push((q, sample));
            }
        }
        self.poll_gpu(w, samples, true); // the one call that may flush: it submits the query
        self.spent_us += qpc_us() - t;
    }

    /// Call once per loop turn (and a few times after the loop): reads the frame statistics and the event queries.
    pub fn poll(&mut self, w: &Window, samples: &mut [Sample]) {
        let t = qpc_us();
        let mut st = DXGI_FRAME_STATISTICS::default();
        match unsafe { w.swap().GetFrameStatistics(&mut st) } {
            Ok(()) => {
                self.stats_ok += 1;
                self.last_stat_count = Some(st.PresentCount);
                let stat = FrameStat { present_count: st.PresentCount, present_refresh: st.PresentRefreshCount, sync_refresh: st.SyncRefreshCount, sync_qpc_us: ticks_us(st.SyncQPCTime as u64) };
                for (i, shown) in self.tracker.observe(stat) {
                    match shown {
                        Shown::At(t) => samples[i].t_displayed = Some(t),
                        Shown::Replaced => samples[i].replaced = true,
                        Shown::NotSeen => {}
                    }
                }
            }
            Err(e) if e.code() == DXGI_ERROR_FRAME_STATISTICS_DISJOINT => self.tracker.disjoint(),
            Err(e) => {
                self.stats_failed += 1;
                self.first_failure.get_or_insert(e.code());
            }
        }
        self.poll_gpu(w, samples, false);
        self.spent_us += qpc_us() - t;
    }

    /// `flush`: let GetData flush the command buffer (only right after the query was ended); later polls must not.
    fn poll_gpu(&mut self, w: &Window, samples: &mut [Sample], flush: bool) {
        let ctx = w.gpu().1;
        let now = qpc_us();
        let flags = if flush { 0 } else { D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32 };
        let idle = &mut self.idle;
        self.pending.retain(|(q, i)| {
            let mut done = BOOL(0);
            // S_FALSE (not finished) is a success code: only the BOOL tells.
            let got = unsafe { ctx.GetData(q, Some(&mut done as *mut BOOL as *mut _), 4, flags) };
            let finished = got.is_ok() && done.as_bool();
            if finished {
                samples[*i].t_gpu = Some(now);
                idle.push(q.clone());
            }
            !finished
        });
    }

    /// One line for the end of the run: how the statistics behaved. A present number that never lines up with the
    /// statistics' (replaced counts too high, last numbers far apart) means the mapping assumption is wrong.
    pub fn notes(&self) -> String {
        format!(
            "display statistics: {} readings ok, {} failed{}, {} disjoint; last present number ours {:?}, statistics {:?}; the probe's own work {:.1} ms in total",
            self.stats_ok,
            self.stats_failed,
            self.first_failure.map_or(String::new(), |h| format!(" (first: {h})")),
            self.tracker.disjoint,
            self.last_present,
            self.last_stat_count,
            self.spent_us as f64 / 1000.0
        )
    }
}
