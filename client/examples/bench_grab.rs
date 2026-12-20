//! External latency meter for the client comparison (lab only), the same for every client: grabs this PC's primary
//! monitor with DXGI Desktop Duplication (in memory only, nothing is saved) and in each grabbed desktop image reads TWO
//! barcodes (see `solclient::bench`): the real pattern drawn by `bench_pattern` at the top-left corner, and the client's
//! echo of it inside the client's window. Latency = real time - echo time, both from the same composed image, so no clock
//! matching: it ends with the client's picture ON the composed desktop (client present and DWM composition included).
//! The client is found by process id; its window is moved (SWP_NOACTIVATE, topmost, never focused) so its client area
//! is the same rectangle for every client and stream size, and below the pattern.
//!   bench_grab --pid P [--seconds 20] [--fps 60] [--mute] [--wait 40] [--monitor secondary] [--series] [--pid-file F]
//! `--monitor secondary` (the head-to-head runs, tests/h2h.rs): everything happens on the first non-primary monitor: its
//! output is grabbed, the pattern (`bench_pattern --monitor secondary`) is at its top-left corner, the client area is
//! (100,100) from there, and a thread places the client's window within 2 ms of its first sight (windows not yet shown
//! too) until the measurement starts; the first rectangle of each window seen is printed as `FIRSTRECT`. `--pid-file F`
//! takes the pid from F once it holds one (the client is started after this program is ready). `--series` prints, for every
//! grab of the measurement, `S <composed us> <real stamp> <echo stamp or 0>` and `FIRST_QPC_US` (when the echo first
//! read), for the freeze, pacing and connect-time figures of the head-to-head runs.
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

    // A WinEvent hook (out of context, own message loop) on the client's windows: create, show and every location change are
    // placed on the wanted rectangle at once, and a visible window of the client that overlaps the PRIMARY monitor is LOGGED
    // (every distinct rectangle, with the time), for the whole session, measurement included.
    static HOOK_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static HOOK_WANT: std::sync::Mutex<(i32, i32, u32, u32)> = std::sync::Mutex::new((0, 0, 0, 0));
    /// (window, rectangle, first seen on the primary, last seen on it, first seen off it again); QPC us, 0 = not yet.
    static HOOK_ON_PRIMARY: std::sync::Mutex<Vec<(isize, String, u64, u64, u64)>> = std::sync::Mutex::new(Vec::new());
    static HOOK_PRIMARY: std::sync::Mutex<(i32, i32)> = std::sync::Mutex::new((0, 0));
    static HOOK_EVENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    unsafe extern "system" fn on_event(_: windows::Win32::UI::Accessibility::HWINEVENTHOOK, _ev: u32, h: HWND, id_object: i32, id_child: i32, _t: u32, _ms: u32) {
        let pid = HOOK_PID.load(std::sync::atomic::Ordering::Relaxed);
        if pid == 0 || id_object != 0 || id_child != 0 || h.is_invalid() {
            return;
        }
        let mut p = 0;
        GetWindowThreadProcessId(h, Some(&mut p));
        if p != pid || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return;
        }
        HOOK_EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return;
        }
        let (pw, ph) = *HOOK_PRIMARY.lock().unwrap();
        let visible = IsWindowVisible(h).as_bool();
        let now = qpc_us();
        let mut v = HOOK_ON_PRIMARY.lock().unwrap();
        if visible && r.left < pw && r.right > 0 && r.top < ph && r.bottom > 0 && r.right - r.left > 100 {
            let line = format!("{},{},{},{}", r.left, r.top, r.right, r.bottom);
            if let Some(e) = v.iter_mut().find(|e| e.0 == h.0 as isize && e.1 == line && e.4 == 0) {
                e.3 = now;
            } else if v.len() < 40 {
                v.push((h.0 as isize, line, now, now, 0));
            }
        } else {
            for e in v.iter_mut().filter(|e| e.0 == h.0 as isize && e.4 == 0) {
                e.4 = now; // the window is not on the primary any more (moved, hidden or gone)
            }
        }
        drop(v);
        let want = *HOOK_WANT.lock().unwrap();
        if want.2 != 0 && r.right - r.left > 100 && (client(h) != Some(want) || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0) {
            place(h, want);
        }
    }

    let usage = "usage: bench_grab --pid P [--seconds 20] [--fps 60] [--mute] [--wait 40] [--monitor secondary] [--series] [--pid-file F]";
    let mut args = std::env::args().skip(1);
    let (mut pid, mut secs, mut fps, mut do_mute, mut wait) = (0u32, 20.0f64, 60u32, false, 40.0f64);
    let (mut secondary, mut series, mut pid_file) = (false, false, None::<String>);
    let skip = 2.0f64;
    while let Some(a) = args.next() {
        let mut v = || args.next().ok_or(usage);
        match a.as_str() {
            "--pid" => pid = v()?.parse()?,
            "--seconds" => secs = v()?.parse()?,
            "--fps" => fps = v()?.parse()?,
            "--wait" => wait = v()?.parse()?,
            "--mute" => do_mute = true,
            "--series" => series = true,
            "--monitor" => secondary = v()? == "secondary",
            "--pid-file" => pid_file = Some(v()?),
            _ => return Err(usage.into()),
        }
    }
    if pid == 0 && pid_file.is_none() {
        return Err(usage.into());
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // physical pixels, like the pattern
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // The primary monitor: the output whose desktop rectangle starts at (0, 0).
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let sec = if secondary { Some(solclient::win::present::secondary_monitor().map_err(|e| e.to_string())?.full) } else { None };
        let is_wanted = |d: RECT| match sec {
            Some(s) => (d.left, d.top) == (s.left, s.top),
            None => d.left == 0 && d.top == 0,
        };
        let (adapter, output) = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .find_map(|a| (0..).map_while(|j| a.EnumOutputs(j).ok()).find(|o| o.GetDesc().is_ok_and(|d| is_wanted(d.DesktopCoordinates))).map(|o| (a, o)))
            .ok_or("no output on the wanted monitor")?;
        let desk = output.GetDesc()?.DesktopCoordinates;
        let (mx, my) = (desk.left, desk.top);
        let want = (mx + 100, my + 100, 1280u32, 720u32);
        if secondary {
            *HOOK_WANT.lock().unwrap() = want;
            *HOOK_PRIMARY.lock().unwrap() = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            std::thread::spawn(|| {
                use windows::Win32::UI::Accessibility::SetWinEventHook;
                const WINEVENT_OUTOFCONTEXT: u32 = 0;
                // EVENT_OBJECT_CREATE 0x8000 .. EVENT_OBJECT_LOCATIONCHANGE 0x800B (create, destroy, show, hide, reorder, focus, ... location)
                let _h = SetWinEventHook(0x8000, 0x800B, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT);
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).as_bool() {
                    let _ = DispatchMessageW(&m);
                }
            });
        }
        let desktop = ((desk.right - desk.left) as u32, (desk.bottom - desk.top) as u32);
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(&adapter.cast::<IDXGIAdapter>()?, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.ok_or("no device")?, ctx.ok_or("no context")?);
        let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
        let (st_real, st_echo) = (staging(&device, BAR_W)?, staging(&device, desktop.0)?);
        println!("desktop {}x{} (system DPI {}), client area wanted {:?}, nominal {fps} fps, {secs} s after a {skip} s skip", desktop.0, desktop.1, GetDpiForSystem(), want);

        let t_start = std::time::Instant::now();
        // The client may be started after this program is ready: its pid arrives in a file. Empty or missing is "not yet".
        let mut pid = pid;
        let read_pid = |f: &str| match std::fs::read_to_string(f) {
            Ok(t) => t.trim().parse::<u32>().unwrap_or(0),
            Err(_) => 0,
        };
        let placing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(secondary));
        let first_rects = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        if secondary {
            // Places every top-level window of the client's process, shown or not, within ms of its first sight, until the measurement starts.
            let (placing, rects, pf) = (placing.clone(), first_rects.clone(), pid_file.clone());
            std::thread::spawn(move || {
                struct All(u32, Vec<isize>);
                unsafe extern "system" fn each_all(h: HWND, l: LPARAM) -> BOOL {
                    let f = &mut *(l.0 as *mut All);
                    let mut p = 0;
                    GetWindowThreadProcessId(h, Some(&mut p));
                    if p == f.0 && !GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) && (IsWindowVisible(h).as_bool() || GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0 != 0) {
                        f.1.push(h.0 as isize);
                    }
                    TRUE
                }
                let (mut seen, mut pid) = (Vec::<isize>::new(), 0u32);
                while placing.load(std::sync::atomic::Ordering::Relaxed) {
                    if pid == 0 {
                        pid = pf.as_ref().map_or(0, |f| match std::fs::read_to_string(f) {
                            Ok(t) => t.trim().parse().unwrap_or(0),
                            Err(_) => 0,
                        });
                    }
                    let mut all = All(pid, Vec::new());
                    if pid != 0 {
                        let _ = EnumWindows(Some(each_all), LPARAM(&mut all as *mut All as isize));
                    }
                    for h in all.1 {
                        let hw = HWND(h as *mut _);
                        let mut r = RECT::default();
                        let _ = GetWindowRect(hw, &mut r);
                        if !seen.contains(&h) {
                            seen.push(h);
                            rects.lock().unwrap().push(format!("{},{},{},{} visible {}", r.left, r.top, r.right, r.bottom, IsWindowVisible(hw).as_bool()));
                        }
                        if client(hw) != Some(want) || GetWindowLongW(hw, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0 {
                            place(hw, want);
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            });
        }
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
        let mut first_qpc = 0u64;
        let (mut echo_reads, mut echo_bad, mut contrast_sum) = (0u64, 0u64, 0.0f64);
        let mut t_wait = std::time::Instant::now();
        loop {
            if pid == 0 {
                pid = pid_file.as_deref().map_or(0, read_pid);
                find.pid = pid;
                HOOK_PID.store(pid, std::sync::atomic::Ordering::Relaxed);
                t_wait = std::time::Instant::now();
            }
            // About twice a second: find the window, put it where it belongs, keep its audio muted.
            if pid != 0 && last_look.elapsed().as_millis() >= if first == 0 { 2 } else { 500 } {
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
            if first == 0 && pid != 0 && t_wait.elapsed().as_secs_f64() > wait {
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
                    let (ox, oy, s) = echo_origin((c.0 - mx, c.1 - my, c.2, c.3), desktop);
                    let row = (oy + f64::from(BAR_H / 2) * s).round() as i64 - 1;
                    let (l, r) = ((ox.floor() as i64 - 2).max(0), ((ox + f64::from(BAR_W) * s).ceil() as i64 + 2).min(i64::from(desktop.0)));
                    (row >= 0 && row + 3 <= i64::from(desktop.1) && r - l > 8).then_some(())?;
                    let (t, luma) = read(&ctx, &st_echo, &tex, (l as u32, row as u32, r as u32), |i| ox + (i as f64 * f64::from(CELL_PX) + f64::from(CELL_PX) / 2.0) * s)?;
                    if measuring {
                        let mut sorted = luma.clone();
                        sorted.sort_unstable();
                        let (lo, hi) = (sorted[..CELLS / 2].iter().map(|&v| f64::from(v)).sum::<f64>(), sorted[CELLS / 2..].iter().map(|&v| f64::from(v)).sum::<f64>());
                        (echo_reads, echo_bad, contrast_sum) = (echo_reads + 1, echo_bad + u64::from(t.is_none()), contrast_sum + (hi - lo) / (CELLS / 2) as f64);
                    }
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
                    first_qpc = first;
                    println!("FIRST_QPC_US {first_qpc}");
                }
                if measuring && series {
                    println!("S {} {} {}", g.at, g.t_real, g.t_echo.unwrap_or(0)); // flushed per line: a client that ends early loses nothing
                }
                if measuring {
                    placing.store(false, std::sync::atomic::Ordering::Relaxed);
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
        for r in first_rects.lock().unwrap().iter() {
            println!("FIRSTRECT {r} (monitor origin {mx},{my}, size {}x{})", desktop.0, desktop.1);
        }
        for (_, line, first, last, left) in HOOK_ON_PRIMARY.lock().unwrap().iter() {
            let gone = if *left == 0 { "never seen leaving".to_string() } else { format!("off the primary at {:.1} ms", (*left - *first) as f64 / 1e3) };
            println!("PRIMARY_RECT at {first} us: {line}; first seen {first} us, last seen on it {:.1} ms later, {gone} (a lower bound: events only)", (*last - *first) as f64 / 1e3);
        }
        println!("PRIMARY_RECTS {} (events seen for the client's windows: {})", HOOK_ON_PRIMARY.lock().unwrap().len(), HOOK_EVENTS.load(std::sync::atomic::Ordering::Relaxed));
        println!("FIRST_QPC_US {first_qpc}");
        println!("ECHO reads={echo_reads} bad={echo_bad} contrast={:.1}", contrast_sum / echo_reads.max(1) as f64);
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
