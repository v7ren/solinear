//! Test pattern for the latency benchmark (lab only): a borderless, topmost window that never takes focus, at the
//! top-left corner of the primary monitor, showing the current QueryPerformanceCounter time as a barcode (see
//! `solclient::bench`), redrawn on every display refresh so the host always has new content to capture.
//! The time encoded is not "now" but the QPC time of the next vblank (from `DwmGetCompositionTimingInfo`): the
//! composition that puts this blit on the desktop. After the following `DwmFlush` the vblank that really happened is
//! compared with the prediction and the misses are counted and printed at exit.
//! `--noise` (with `--monitor secondary`): instead of the barcode the window covers the whole monitor with flat random 8x8 blocks, new everywhere every frame (a changing load for the encoder; easier than per-pixel noise).
//!   cargo run --release --example bench_pattern -- [--seconds N]    (default 10; also ends on WM_CLOSE)
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use solclient::bench::{encode, BAR_H, BAR_W, CELLS, CELL_PX};
    use windows::core::w;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Dwm::{DwmFlush, DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    // The DWM's next vblank (QPC us; the data are consistent with it being the upcoming one: it reads one period ahead right after a `DwmFlush` returns) and the refresh period (us).
    unsafe fn timing() -> Option<(u64, u64)> {
        let mut t = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
        DwmGetCompositionTimingInfo(HWND::default(), &mut t).ok()?;
        let us = solclient::win::bench::ticks_us;
        (t.qpcRefreshPeriod > 0).then(|| (us(t.qpcVBlank), us(t.qpcRefreshPeriod)))
    }

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(h, m, w, l),
        }
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut secs, mut secondary, mut noise) = (10.0, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.as_slice().first().map(String::as_str)) {
            ("--seconds", Some(n)) => (secs, _) = (n.parse()?, it.next()),
            ("--monitor", Some("secondary")) => (secondary, _) = (true, it.next()),
            ("--monitor", Some("primary")) => _ = it.next(),
            ("--noise", _) => noise = true,
            _ => return Err("usage: bench_pattern [--seconds N] [--monitor secondary|primary] [--noise]".into()),
        }
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // sizes are physical pixels
        let inst = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: w!("solclient-bench-pattern"), ..Default::default() });
        // The primary monitor's top-left corner is always (0, 0); the secondary one is looked up (lab demo only: the DWM
        // timing the stamp is predicted from is not the secondary's, so its stamps are not meant for the latency meter).
        let (x, y, bw, bh) = if secondary {
            let m = solclient::win::present::secondary_monitor().map_err(|e| e.to_string())?;
            let f = m.full;
            if noise { (f.left, f.top, (f.right - f.left) as u32, (f.bottom - f.top) as u32) } else { (f.left, f.top, BAR_W, BAR_H) }
        } else if noise {
            return Err("--noise needs --monitor secondary".into());
        } else {
            (0, 0, BAR_W, BAR_H)
        };
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("solclient-bench-pattern"), w!(""), WS_POPUP, x, y, bw as i32, bh as i32, None, None, Some(inst.into()), None)?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        println!("pattern rectangle: x {x}, y {y}, {bw} x {bh} physical pixels on the {} monitor ({CELLS} cells of {CELL_PX} px)", if secondary { "secondary" } else { "primary" });
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: bw as i32, biHeight: -(bh as i32), biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut pixels = vec![0u32; (bw * bh) as usize];
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let t0 = std::time::Instant::now();
        let mut msg = MSG::default();
        // Prediction check: the vblank that just happened (DWM's next one minus a period) against the predicted one; a miss
        // is more than 1 ms apart (a skipped refresh shows as a whole period).
        let (mut loops, mut misses, mut worst) = (0u64, 0u64, 0i64);
        let mut predicted;
        // Said every 200 refreshes too: a test that kills this program at the end of its run still has the last tally.
        let say = |l: u64, m: u64, w: i64| println!("{l} refreshes checked, {m} predictions off by more than 1 ms (worst {:.2} ms)", w as f64 / 1000.0);
        'run: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                DispatchMessageW(&msg);
            }
            if t0.elapsed().as_secs_f64() >= secs {
                let _ = DestroyWindow(hwnd);
                continue;
            }
            // The next vblank after now, whichever way round the DWM reports its vblank time.
            let now = solclient::win::bench::qpc_us();
            predicted = timing().map(|(vb, period)| now + (vb.wrapping_sub(now) as i64).rem_euclid(period as i64) as u64);
            if noise {
                for band in pixels.chunks_mut(bw as usize * 8) {
                    let (top, rest) = band.split_at_mut(bw as usize);
                    for blk in top.chunks_mut(8) {
                        rng ^= rng << 13; // xorshift64
                        rng ^= rng >> 7;
                        rng ^= rng << 17;
                        blk.fill(rng as u32 & 0x00FF_FFFF);
                    }
                    for row in rest.chunks_mut(bw as usize) {
                        row.copy_from_slice(top);
                    }
                }
            } else {
                let cells = encode(predicted.unwrap_or(now));
                for row in pixels.chunks_exact_mut(BAR_W as usize) {
                    for (px, c) in row.iter_mut().zip(cells.iter().flat_map(|&c| std::iter::repeat_n(c, CELL_PX as usize))) {
                        *px = if c { 0x00FF_FFFF } else { 0 };
                    }
                }
            }
            let dc = GetDC(Some(hwnd)); // held only for the blit, so no path (timeout, WM_CLOSE) leaves it open
            StretchDIBits(dc, 0, 0, bw as i32, bh as i32, 0, 0, bw as i32, bh as i32, Some(pixels.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY);
            ReleaseDC(Some(hwnd), dc);
            if DwmFlush().is_err() {
                std::thread::sleep(std::time::Duration::from_millis(5)); // no composition clock: do not spin
                continue;
            }
            if let (Some(p), Some((vb, period))) = (predicted, timing()) {
                let off = solclient::bench::diff_us(vb, p) - period as i64;
                (loops, misses, worst) = (loops + 1, misses + u64::from(off.abs() > 1000), worst.max(off.abs()));
                if loops % 200 == 0 {
                    say(loops, misses, worst);
                }
            }
        }
        say(loops, misses, worst);
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("bench_pattern is Windows only");
}
