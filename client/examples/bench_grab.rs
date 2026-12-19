//! External latency meter for the client comparison (lab only), the same for every client: grabs this PC's primary
//! monitor with DXGI Desktop Duplication (in memory only, nothing is saved) and in each grabbed desktop image reads TWO
//! barcodes (see `solclient::bench`): the real pattern drawn by `bench_pattern` at the top-left corner, and the client's
//! echo of it inside the client's window. Latency = real time - echo time, both from the same composed image, so no clock
//! matching: it ends with the client's picture ON the composed desktop (client present and DWM composition included).
//! The client is found by process id; its window is moved (SWP_NOACTIVATE, topmost, never focused) so its client area
//! is the same rectangle for every client and stream size, and below the pattern.
//!   bench_grab --pid P [--seconds 20] [--fps 60] [--mute] [--wait 40]
//! The client area is 1280x720 at (100,100). It waits (up to --wait s) for the first grab with both barcodes readable,
//! skips 2 s, then measures --seconds s. The window is placed before the measurement only: during it, a window that moved
//! or lost its topmost state is counted and reported, not touched. Latency is over first-appearance grabs (see `grab_stats`).
//! `--mute` keeps muting the client's WASAPI sessions (a client we cannot start muted). Last line printed: `RESULT ...`.
//! Resolution: the pattern and the desktop change at most once per refresh (5 ms at 200 Hz), so latency comes in steps of
//! about one refresh and a frame rate above the refresh rate cannot be seen.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use solclient::bench::{decode, echo_origin, grab_stats, Grab, BAR_H, BAR_W, CELLS, CELL_PX};
    use solclient::win::bench::{qpc_us, ticks_us};
    use windows::core::{Interface, BOOL};
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::HiDpi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    struct Find {
        pid: u32,
        best: HWND,
        area: i64,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let f = &mut *(l.0 as *mut Find);
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut r = RECT::default();
        if pid == f.pid && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && !GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) && GetWindowRect(h, &mut r).is_ok() {
            let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
            if r.right - r.left > 200 && r.bottom - r.top > 100 && area > f.area {
                (f.best, f.area) = (h, area);
            }
        }
        TRUE
    }
    // The client area of `h` on the desktop (x, y, w, h), physical pixels.
    unsafe fn client(h: HWND) -> Option<(i32, i32, u32, u32)> {
        let (mut r, mut p) = (RECT::default(), POINT::default());
        (GetClientRect(h, &mut r).is_ok() && ClientToScreen(h, &mut p).as_bool()).then_some((p.x, p.y, r.right as u32, r.bottom as u32))
    }
    // Moves and sizes `h` so its client area is `c`, above other windows, without taking focus, without waiting for it.
    unsafe fn place(h: HWND, c: (i32, i32, u32, u32)) {
        let mut r = RECT { left: c.0, top: c.1, right: c.0 + c.2 as i32, bottom: c.1 + c.3 as i32 };
        let (style, ex) = (GetWindowLongW(h, GWL_STYLE) as u32, GetWindowLongW(h, GWL_EXSTYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut r, WINDOW_STYLE(style), false, WINDOW_EX_STYLE(ex), GetDpiForWindow(h));
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
    // Mutes every audio session of process `pid` on the default output; how many were found.
    unsafe fn mute(pid: u32) -> windows::core::Result<u32> {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let m: IAudioSessionManager2 = e.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
        let list = m.GetSessionEnumerator()?;
        let mut n = 0;
        for i in 0..list.GetCount()? {
            let s = list.GetSession(i)?;
            if s.cast::<IAudioSessionControl2>()?.GetProcessId()? == pid {
                s.cast::<ISimpleAudioVolume>()?.SetMute(true, std::ptr::null())?;
                n += 1;
            }
        }
        Ok(n)
    }
    // For the failure message: whether the target is cloaked or topmost, and the visible windows above it in the z-order
    // that overlap `c` (up to 6; a window in a higher band, such as a shell flyout, is not in this chain).
    unsafe fn who(target: HWND, c: (i32, i32, u32, u32)) -> String {
        let mut cloaked = 0u32;
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(target, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
        let mut above = String::new();
        let (mut w, mut n) = (GetWindow(target, GW_HWNDPREV), 0);
        while let Ok(o) = w {
            let mut r = RECT::default();
            if n < 6 && IsWindowVisible(o).as_bool() && GetWindowRect(o, &mut r).is_ok() && r.left < c.0 + c.2 as i32 && r.right > c.0 && r.top < c.1 + c.3 as i32 && r.bottom > c.1 {
                let (mut p, mut cls) = (0, [0u16; 48]);
                GetWindowThreadProcessId(o, Some(&mut p));
                let k = GetClassNameW(o, &mut cls) as usize;
                above += &format!(" [pid {p} {} {},{},{},{}]", String::from_utf16_lossy(&cls[..k]), r.left, r.top, r.right, r.bottom);
                n += 1;
            }
            w = GetWindow(o, GW_HWNDPREV);
        }
        format!("target cloaked {cloaked}, topmost {}, windows above it over the client area:{above}", GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0)
    }
    // A 3-row staging texture `w` wide for the strips copied out of the desktop image.
    unsafe fn staging(d: &ID3D11Device, w: u32) -> windows::core::Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC { Width: w, Height: 3, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
        let mut t = None;
        d.CreateTexture2D(&desc, None, Some(&mut t))?;
        Ok(t.unwrap())
    }
    // Copies columns left..right of rows top..top+3 of `src` into `st`, reads the barcode whose cell centres are at
    // `at(i)` (x in desktop pixels), each as the mean luma of a 3x3 block.
    unsafe fn read(ctx: &ID3D11DeviceContext, st: &ID3D11Texture2D, src: &ID3D11Texture2D, (left, top, right): (u32, u32, u32), at: impl Fn(usize) -> f64) -> Option<(Option<u64>, Vec<u8>)> {
        let b = D3D11_BOX { left, top, front: 0, right, bottom: top + 3, back: 1 };
        ctx.CopySubresourceRegion(st, 0, 0, 0, 0, src, 0, Some(&b));
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
        let luma: Vec<u8> = (0..CELLS)
            .map(|i| {
                let x = (at(i).round() as i64 - i64::from(left)).clamp(1, i64::from(right - left) - 2) as usize;
                let mut sum = 0u32;
                for row in 0..3 {
                    let p = std::slice::from_raw_parts((m.pData as *const u8).add(row * m.RowPitch as usize + (x - 1) * 4), 12);
                    sum += p.chunks_exact(4).map(|px| (u32::from(px[0]) * 29 + u32::from(px[1]) * 150 + u32::from(px[2]) * 77) >> 8).sum::<u32>();
                }
                (sum / 9) as u8
            })
            .collect();
        ctx.Unmap(st, 0);
        Some((decode(&luma), luma))
    }

    let usage = "usage: bench_grab --pid P [--seconds 20] [--fps 60] [--mute] [--wait 40]";
    let mut args = std::env::args().skip(1);
    let (mut pid, mut secs, mut fps, mut do_mute, mut wait) = (0u32, 20.0f64, 60u32, false, 40.0f64);
    let (want, skip) = ((100, 100, 1280u32, 720u32), 2.0f64);
    while let Some(a) = args.next() {
        let mut v = || args.next().ok_or(usage);
        match a.as_str() {
            "--pid" => pid = v()?.parse()?,
            "--seconds" => secs = v()?.parse()?,
            "--fps" => fps = v()?.parse()?,
            "--wait" => wait = v()?.parse()?,
            "--mute" => do_mute = true,
            _ => return Err(usage.into()),
        }
    }
    if pid == 0 {
        return Err(usage.into());
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // physical pixels, like the pattern
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // The primary monitor: the output whose desktop rectangle starts at (0, 0).
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let (adapter, output) = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .find_map(|a| (0..).map_while(|j| a.EnumOutputs(j).ok()).find(|o| o.GetDesc().is_ok_and(|d| d.DesktopCoordinates.left == 0 && d.DesktopCoordinates.top == 0)).map(|o| (a, o)))
            .ok_or("no primary output")?;
        let desk = output.GetDesc()?.DesktopCoordinates;
        let desktop = ((desk.right - desk.left) as u32, (desk.bottom - desk.top) as u32);
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(&adapter.cast::<IDXGIAdapter>()?, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.ok_or("no device")?, ctx.ok_or("no context")?);
        let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
        let (st_real, st_echo) = (staging(&device, BAR_W)?, staging(&device, desktop.0)?);
        println!("desktop {}x{} (system DPI {}), client area wanted {:?}, nominal {fps} fps, {secs} s after a {skip} s skip", desktop.0, desktop.1, GetDpiForSystem(), want);

        let t_start = std::time::Instant::now();
        let mut find = Find { pid, best: HWND::default(), area: 0 };
        let mut last_look = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let (mut hwnd, mut muted) = (HWND::default(), 0u32);
        let (mut grabs, mut first, mut total) = (Vec::<Grab>::new(), 0u64, 0usize);
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        // For the failure message: the client area and the 60 cell luma values (numbers only) of the last echo that was tried.
        let mut last_echo = ((0, 0, 0, 0), Vec::<u8>::new());
        let (mut last_status, mut readable) = (std::time::Instant::now() - std::time::Duration::from_secs(2), 0u64);
        // Counters: pictures with the same real time as the one before, desktop frames that hold several updates, and, during the
        // measurement, looks where the window had moved or lost topmost (it is not touched then); when topmost was first seen lost.
        let (mut repeat_real, mut accum, mut moved, mut lost_at, mut last_real) = (0u64, 0u64, 0u64, None::<f64>, 0u64);
        loop {
            // About twice a second: find the window, put it where it belongs, keep its audio muted.
            if last_look.elapsed().as_millis() >= 500 {
                last_look = std::time::Instant::now();
                find.best = HWND::default();
                find.area = 0;
                let _ = EnumWindows(Some(each), LPARAM(&mut find as *mut Find as isize));
                hwnd = find.best;
                if !hwnd.is_invalid() {
                    let topmost = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
                    if !topmost && lost_at.is_none() && first != 0 {
                        lost_at = Some(t_start.elapsed().as_secs_f64());
                    }
                    let off = client(hwnd) != Some(want) || !topmost;
                    if !(first != 0 && ticks_us_since(first) >= skip) {
                        if off {
                            place(hwnd, want);
                        }
                    } else {
                        moved += u64::from(off);
                    }
                }
                if do_mute {
                    muted = muted.max(mute(pid).unwrap_or(0));
                }
            }
            if last_status.elapsed().as_secs() >= 2 {
                last_status = std::time::Instant::now();
                let m = last_echo.1.iter().map(|&v| u32::from(v)).sum::<u32>() / last_echo.1.len().max(1) as u32;
                println!("t {:.0} s: grabs {total}, echo readable {readable}, client {:?}, mean luma of the last echo row {m}", t_start.elapsed().as_secs_f64(), client(hwnd));
            }
            let measuring = first != 0 && ticks_us_since(first) >= skip;
            if first == 0 && t_start.elapsed().as_secs_f64() > wait {
                return Err(format!("no grab with both barcodes readable within {wait} s (window found: {}; last client area tried {:?}, wanted {want:?}; {}; echo cell luma {:?})", !hwnd.is_invalid(), last_echo.0, if hwnd.is_invalid() { String::new() } else { who(hwnd, last_echo.0) }, last_echo.1).into());
            }
            if measuring && ticks_us_since(first) >= skip + secs {
                break;
            }
            let mut res = None;
            match dup.AcquireNextFrame(100, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) => return Err(format!("desktop duplication: {e}").into()),
            }
            let grabbed = (|| {
                let tex: ID3D11Texture2D = res?.cast().ok()?;
                // A pointer-only update presents nothing new.
                (info.LastPresentTime != 0).then_some(())?;
                let t_real = read(&ctx, &st_real, &tex, (0, BAR_H / 2 - 1, BAR_W), |i| f64::from(i as u32 * CELL_PX + CELL_PX / 2))?.0?;
                let echo = (!hwnd.is_invalid()).then(|| client(hwnd)).flatten().and_then(|c| {
                    let (ox, oy, s) = echo_origin(c, desktop);
                    let row = (oy + f64::from(BAR_H / 2) * s).round() as i64 - 1;
                    let (l, r) = ((ox.floor() as i64 - 2).max(0), ((ox + f64::from(BAR_W) * s).ceil() as i64 + 2).min(i64::from(desktop.0)));
                    (row >= 0 && row + 3 <= i64::from(desktop.1) && r - l > 8).then_some(())?;
                    let (t, luma) = read(&ctx, &st_echo, &tex, (l as u32, row as u32, r as u32), |i| ox + (i as f64 * f64::from(CELL_PX) + f64::from(CELL_PX) / 2.0) * s)?;
                    last_echo = (c, luma);
                    t
                });
                Some(Grab { t_real, t_echo: echo, at: ticks_us(info.LastPresentTime as u64) })
            })();
            let _ = dup.ReleaseFrame();
            if let Some(g) = grabbed {
                readable += u64::from(g.t_echo.is_some());
                if first == 0 && g.t_echo.is_some() {
                    first = qpc_us();
                }
                total += 1;
                // Every grab is kept (`grab_stats` dedupes the real side); the repeats are only counted.
                if measuring {
                    repeat_real += u64::from(g.t_real == last_real);
                    accum += u64::from(info.AccumulatedFrames > 1);
                    grabs.push(g);
                }
                last_real = g.t_real;
            }
        }
        // Percentiles over what was measured only; `total` counts every grab with a readable real pattern, warm-up included.
        let s = grab_stats(&grabs, secs, fps);
        let pc = |p: &Option<solclient::bench::Pct>| p.as_ref().map_or("n/a".into(), |p| format!("p50 {:.2}  p95 {:.2}  p99 {:.2}  mean {:.2}  max {:.2}", p.p50, p.p95, p.p99, p.mean, p.max));
        println!("grabs {} (readable real pattern in {total} including warm-up), with both barcodes readable {}", s.grabs, s.both);
        println!("window found {}, audio sessions muted {muted}; {}", !hwnd.is_invalid(), if hwnd.is_invalid() { String::new() } else { who(hwnd, client(hwnd).unwrap_or(want)) });
        println!("latency, real - echo, first appearance only (ms)  {}  (mean {:?})", pc(&s.latency), s.mean_ci);
        println!("latency over every grab (ms)  {}", pc(&s.latency_all));
        println!("displayed fps {:.1} (distinct echo times per second)", s.fps);
        println!("interval of new echoes (ms) {}", pc(&s.pace));
        println!("|interval - {:.2}| (ms)      {}", 1000.0 / f64::from(fps), pc(&s.off));
        let class = {
            let mut c = [0u16; 64];
            let n = if hwnd.is_invalid() { 0 } else { GetClassNameW(hwnd, &mut c) as usize };
            String::from_utf16_lossy(&c[..n])
        };
        println!("window class {class}, hung {}, topmost {}, first seen lost at {lost_at:?} s, moved or not topmost in {moved} looks during the measurement", !hwnd.is_invalid() && IsHungAppWindow(hwnd).as_bool(), !hwnd.is_invalid() && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0);
        println!("repeated real times {repeat_real}, desktop frames with AccumulatedFrames > 1: {accum}, grabs counted {} in {secs} s", s.grabs);
        println!("stamp lead (real - the image's own present time, ms) {}", pc(&s.lead));
        let refresh = {
            let mut t = windows::Win32::Graphics::Dwm::DWM_TIMING_INFO { cbSize: std::mem::size_of::<windows::Win32::Graphics::Dwm::DWM_TIMING_INFO>() as u32, ..Default::default() };
            windows::Win32::Graphics::Dwm::DwmGetCompositionTimingInfo(HWND::default(), &mut t).ok().map_or(0.0, |_| f64::from(t.rateRefresh.uiNumerator) / f64::from(t.rateRefresh.uiDenominator.max(1)))
        };
        // INVALID = the METER missed compositions (frames that hold several updates, or echoes whose real stamp was never
        // seen), each over 1%. The pattern repeating its stamp (fewer distinct real stamps than refreshes) is information only.
        let grabs_n = s.grabs.max(1) as f64;
        let invalid = accum as f64 / grabs_n > 0.01 || s.missing as f64 / s.first.len().max(1) as f64 > 0.01;
        println!("meter: AccumulatedFrames > 1 in {accum} of {} grabs, echoes without a seen real stamp {} of {}: {}; for information: distinct real stamps {:.1} a second at {refresh:.1} Hz (the pattern repeats its stamp in some compositions), new echoes first seen in a repeated-real grab {}", s.grabs, s.missing, s.first.len(), if invalid { "INVALID (the meter missed compositions)" } else { "ok" }, s.real_per_s, s.in_repeat);
        println!("{} muted={muted} repeat_real={repeat_real} accum={accum} moved={moved} refresh={refresh:.1} invalid={}", s.line(), u8::from(invalid));
    }
    Ok(())
}

// Seconds from QPC time `first` (us) to now.
#[cfg(windows)]
fn ticks_us_since(first: u64) -> f64 {
    solclient::bench::diff_us(solclient::win::bench::qpc_us(), first) as f64 / 1e6
}

#[cfg(not(windows))]
fn main() {
    eprintln!("bench_grab is Windows only");
}
