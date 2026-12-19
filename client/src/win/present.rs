//! A resizable, DPI-aware Win32 window with a flip-model swap chain that follows its client area; the D3D11 video
//! processor turns NV12 pictures into its back buffer, letterboxed. Alt+Enter toggles borderless fullscreen.
use super::capture::Capture;
use super::decode::{Colour, Decoder, Picture};
use windows::Win32::Media::MediaFoundation::{MFNominalRange_0_255, MFVideoPrimaries_BT2020, MFVideoTransFunc_2084, MFVideoTransFunc_HLG, MFVideoTransferMatrix_BT2020_10, MFVideoTransferMatrix_BT2020_12, MFVideoTransferMatrix_BT601};
use crate::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard};
use windows::core::{w, Interface, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::{GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Input::Ime::{ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_RESULTSTR};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The stream size `solclient play` asks the host for; the window follows whatever size the user gives it.
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;

const STYLE: WINDOW_STYLE = WS_OVERLAPPEDWINDOW;

static CLOSED: AtomicBool = AtomicBool::new(false);
/// Alt+Enter was pressed; `pump` does the toggle outside the window procedure.
static TOGGLE: AtomicBool = AtomicBool::new(false);
/// The stats overlay is wanted (Ctrl+Alt+S or `play --stats`); the play loop reads it and shows or drops the overlay.
static STATS: AtomicBool = AtomicBool::new(false);
/// `slot::Handle::set_fullscreen`: 1 = wanted on, 2 = wanted off, 0 = nothing asked; `pump` takes it (the window thread does the toggle).
static WANT_FULLSCREEN: AtomicU8 = AtomicU8::new(0);
/// The private message `slot::Handle::set_mouse_capture` posts (capture state and the cursor are per window thread). Only a message with both
/// magic values is obeyed; wParam is `MOUSE_MAGIC` (off) or `MOUSE_MAGIC + 1` (on).
const WM_MOUSE_CAPTURE: u32 = WM_APP + 1;
const MOUSE_MAGIC: usize = 0x534F_4C00;
const MOUSE_MAGIC_L: isize = 0x4D43_4150;
/// The newest client size from WM_SIZE (width << 32 | height), never a minimised 0 x 0; `draw` resizes the swap chain to it.
static CLIENT: AtomicU64 = AtomicU64::new(0);

/// What the window procedure turns keyboard and mouse messages into; `Window::take_input` empties it.
static CAPTURE: Mutex<Capture> = Mutex::new(Capture::new((0, 0), (0, 0)));

/// Never held across a call that can run the window procedure.
pub(super) fn capture() -> MutexGuard<'static, Capture> {
    CAPTURE.lock().unwrap_or_else(|e| e.into_inner())
}

fn pack((w, h): (u32, u32)) -> u64 {
    u64::from(w) << 32 | u64::from(h)
}

/// Win, Alt+Tab ...: the hook swallowed them, they go the way keys go.
fn feed_hook_keys(c: &mut Capture) {
    for e in super::syskeys::drain() {
        let (msg, w, l) = super::syskeys::message(&e);
        c.message(msg, w, l);
    }
}

/// True when asking for `want` (1 on, 2 off, else nothing) means a toggle now. A minimised window waits (the wish stays pending).
fn fullscreen_change(current: bool, want: u8, minimised: bool) -> bool {
    !minimised && ((want == 1 && !current) || (want == 2 && current))
}

/// `--capture-mouse` and `Handle::set_mouse_capture(true)`: arms the capture, which starts at the first focus (never takes it), at once if the
/// window has it now. Window thread only.
unsafe fn arm_capture(h: HWND) {
    capture().arm_mouse();
    if GetFocus() == h {
        capture().message(WM_SETFOCUS, 0, 0);
    }
    let acts = capture().mouse_actions();
    apply_cursor(h, &acts);
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSE_CAPTURE {
        if l.0 == MOUSE_MAGIC_L && (w.0 == MOUSE_MAGIC || w.0 == MOUSE_MAGIC + 1) {
            if w.0 == MOUSE_MAGIC {
                capture().release_mouse();
                let acts = capture().mouse_actions();
                apply_cursor(h, &acts);
            } else {
                arm_capture(h);
            }
        }
        return LRESULT(0); // never input, never forwarded
    }
    // Touch and pen: handled here, so Windows makes no mouse messages from them (see `pointer.rs`).
    if super::pointer::is_pointer_message(msg) && super::pointer::handle(h, msg, w) {
        return LRESULT(0);
    }
    let (buttons, cursor) = {
        let mut c = capture();
        // Keys the hook took came before this message: they go first, so the host sees them in the order they were pressed.
        if (WM_KEYDOWN..=WM_SYSKEYUP).contains(&msg) || msg == WM_KILLFOCUS {
            feed_hook_keys(&mut c);
        }
        c.message(msg, w.0, l.0);
        (c.buttons_down(), c.mouse_actions())
    };
    apply_cursor(h, &cursor);
    for a in &cursor {
        use crate::mousecap::Action;
        match a {
            Action::ToggleStats => {
                STATS.fetch_xor(true, Ordering::Relaxed);
            }
            Action::Quit => CLOSED.store(true, Ordering::Relaxed),
            Action::Fullscreen => TOGGLE.store(true, Ordering::Relaxed),
            Action::Minimise => {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            _ => {}
        }
    }
    // Own the mouse while a button is down, so its release outside the window still reaches us and the host. The
    // guard is dropped first: ReleaseCapture runs this procedure again (WM_CAPTURECHANGED).
    match msg {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            SetCapture(h);
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP if !buttons => {
            let _ = ReleaseCapture();
        }
        _ => {}
    }
    match msg {
        // Tapping Alt or F10 would start menu mode, which stops the pump until a key is pressed.
        WM_SYSCOMMAND if w.0 & 0xFFF0 == SC_KEYMENU as usize => {}
        WM_CLOSE => CLOSED.store(true, Ordering::Relaxed),
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize && capture().esc_closes => CLOSED.store(true, Ordering::Relaxed),
        WM_SIZE if w.0 != SIZE_MINIMIZED as usize => {
            let size = (l.0 as u32 & 0xFFFF, l.0 as u32 >> 16 & 0xFFFF);
            if size.0 > 0 && size.1 > 0 {
                CLIENT.store(pack(size), Ordering::Relaxed);
                capture().client = size;
            }
        }
        // Alt+Enter arrives as a system key; bit 30 of lparam is set for auto-repeat.
        WM_SYSKEYDOWN if w.0 == VK_RETURN.0 as usize => {
            if l.0 & 1 << 30 == 0 {
                TOGGLE.store(true, Ordering::Relaxed);
            }
        }
        WM_SYSCHAR if w.0 == 13 => {} // no beep for Alt+Enter
        // The one way IME text gets out: the result string goes to the capture, then DefWindowProc runs on (the IME's own
        // composition window needs it). It turns the result into WM_IME_CHAR, which is swallowed below, so no WM_CHAR is made from it.
        WM_IME_COMPOSITION => {
            if l.0 as u32 & GCS_RESULTSTR.0 != 0 {
                let units = ime_result(h);
                capture().ime_result(&units);
            }
            return DefWindowProcW(h, msg, w, l);
        }
        WM_IME_CHAR => {}
        WM_INPUT => {
            if let Some((dx, dy)) = raw_delta(l) {
                capture().mouse_delta(dx, dy);
            }
            return DefWindowProcW(h, msg, w, l);
        }
        // Moved to a monitor with another scale: take the size Windows suggests (not while fullscreen); WM_SIZE follows.
        WM_DPICHANGED if GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CAPTION.0 != 0 => {
            let r = *(l.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        _ => return DefWindowProcW(h, msg, w, l),
    }
    LRESULT(0)
}

/// The result string of the IME composition that just ended (UTF-16), empty when there is none.
unsafe fn ime_result(h: HWND) -> Vec<u16> {
    let imc = ImmGetContext(h);
    if imc.is_invalid() {
        return Vec::new();
    }
    let bytes = ImmGetCompositionStringW(imc, GCS_RESULTSTR, None, 0).max(0) as usize;
    let mut units = vec![0u16; bytes / 2];
    let got = ImmGetCompositionStringW(imc, GCS_RESULTSTR, Some(units.as_mut_ptr().cast()), bytes as u32);
    let _ = ImmReleaseContext(h, imc);
    units.truncate(got.max(0) as usize / 2);
    units
}

/// Carries out the cursor actions of the mouse capture state machine (`mousecap`): they come in balanced pairs, so
/// `ShowCursor` is called as often with true as with false.
unsafe fn apply_cursor(h: HWND, actions: &[crate::mousecap::Action]) {
    use crate::mousecap::Action;
    let mut failed = false;
    for a in actions {
        match a {
            Action::Clip => {
                let (mut r, mut tl, mut br) = (RECT::default(), POINT::default(), POINT::default());
                if GetClientRect(h, &mut r).is_ok() {
                    (br.x, br.y) = (r.right, r.bottom);
                    if ClientToScreen(h, &mut tl).as_bool() && ClientToScreen(h, &mut br).as_bool() {
                        let _ = ClipCursor(Some(&RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }));
                    }
                }
            }
            Action::Unclip => {
                let _ = ClipCursor(None);
            }
            // Raw input is on only while captured: no WM_INPUT cost otherwise, and no failure path for plain play.
            Action::Hide => {
                ShowCursor(false);
                let raw = raw_mouse(h, true);
                if raw.is_ok() {
                    super::syskeys::capture_started(h); // not after a failed capture: it would be removed again at once
                }
                failed |= raw.is_err();
            }
            Action::Show => {
                ShowCursor(true);
                let _ = raw_mouse(h, false);
                super::syskeys::capture_ended();
            }
            Action::ReleaseKeys | Action::Send(_) | Action::ToggleStats | Action::Quit | Action::Fullscreen | Action::Minimise => {}
        }
    }
    if failed {
        eprintln!("mouse capture: raw mouse input could not be registered, capture released");
        let acts = {
            let mut c = capture();
            c.release_mouse();
            c.mouse_actions()
        };
        apply_cursor(h, &acts);
    }
}

unsafe fn raw_mouse(h: HWND, on: bool) -> windows::core::Result<()> {
    let dev = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: if on { Default::default() } else { RIDEV_REMOVE }, hwndTarget: if on { h } else { HWND::default() } };
    RegisterRawInputDevices(&[dev], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
}

/// The relative motion of a WM_INPUT mouse report. Devices that report absolute positions (remote desktop, tablets, some
/// virtual mice) are ignored: their numbers are positions, not motion.
unsafe fn raw_delta(l: LPARAM) -> Option<(i32, i32)> {
    let mut raw = std::mem::MaybeUninit::<RAWINPUT>::zeroed();
    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
    let got = GetRawInputData(HRAWINPUT(l.0 as *mut _), RID_INPUT, Some(raw.as_mut_ptr().cast()), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32);
    if got == u32::MAX {
        return None;
    }
    let raw = raw.assume_init();
    // MOUSE_MOVE_ABSOLUTE = 1 in usFlags
    (raw.header.dwType == RIM_TYPEMOUSE.0 && raw.data.mouse.usFlags.0 & 1 == 0).then_some((raw.data.mouse.lLastX, raw.data.mouse.lLastY))
}

/// The largest rectangle with the picture's aspect ratio that fits in `dst`, centred; the rest of `dst` stays black.
pub(super) fn letterbox(src: (u32, u32), dst: (u32, u32)) -> RECT {
    let (sw, sh, dw, dh) = (u64::from(src.0), u64::from(src.1), u64::from(dst.0), u64::from(dst.1));
    let (w, h) = if sw == 0 || sh == 0 { (dw, dh) } else if dw * sh <= dh * sw { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    let (l, t) = ((dw - w) / 2, (dh - h) / 2);
    RECT { left: l as i32, top: t as i32, right: (l + w) as i32, bottom: (t + h) as i32 }
}

/// The client area to open with: the stream's size in physical pixels, or the stream scaled down to fit `max`.
fn initial_client(stream: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    if stream.0 <= max.0 && stream.1 <= max.1 {
        return stream;
    }
    let r = letterbox(stream, max);
    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

/// What ended `Window::wait_ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    Slot,
    Input,
    Timeout,
}

/// Present options (see NOTES, "Closing the gap to Moonlight"): both are ON by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentOpts {
    /// Tearing allowed (DXGI_FEATURE_PRESENT_ALLOW_TEARING): `Present(0, ALLOW_TEARING)` without V-sync (ON by default:
    /// in a window it took a refresh off the latency at 1080p200, see NOTES; it trades possible tear lines for that). `play` clears it
    /// with `--vsync` (sync interval 1, the chain is then made without the flag); ignored, with a message, when the system does not support it.
    pub tearing: bool,
    /// Waitable swap chain, maximum frame latency 1 (ON by default; measured at 1080p200: 11 ms against 23 ms without):
    /// `Window::ready` says whether a new frame may be queued without `Present` having to wait. `Player::run_with` waits on
    /// it for at most 20 ms and wakes for window messages, input and audio (`Window::wait_ready`).
    pub waitable: bool,
    /// Open the window centred on the first non-primary monitor (`play --monitor secondary`); fails when there is none.
    pub secondary: bool,
    /// Never show the window (tests: posted messages still reach a hidden window; nothing appears on any monitor, nothing takes focus).
    pub hidden: bool,
    /// 10-bit SDR (`play --10bit`, OFF by default): the player opens an HEVC Main10 decoder (P010); the window still shows 8-bit SDR.
    pub ten_bit: bool,
    /// The 8-bit stream is full range (0-255), as the ANNOUNCE asked (`play --range`, `StreamConfig::full_range`): the video processor reads it as such. The default is limited, which is
    /// what a stream made with the old ANNOUNCE and every recorded one is; `slot::play_session` sets it from the config. Not used in a 10-bit session (the decoder's colour space rules there).
    pub full_range: bool,
}

impl Default for PresentOpts {
    fn default() -> Self {
        PresentOpts { tearing: true, waitable: true, secondary: false, hidden: false, ten_bit: false, full_range: false }
    }
}

/// DXGI_SWAP_CHAIN_FLAG bits for `opts` (tearing only when the system supports it). They must be the same at creation and
/// in every `ResizeBuffers`.
fn swap_flags(opts: PresentOpts, tearing_supported: bool) -> i32 {
    let mut f = 0;
    if opts.tearing && tearing_supported {
        f |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0;
    }
    if opts.waitable {
        f |= DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0;
    }
    f
}

/// Present's arguments: sync interval 1 with vsync; else 0, with ALLOW_TEARING when the swap chain was made for it.
fn present_args(vsync: bool, tearing: bool) -> (u32, DXGI_PRESENT) {
    (u32::from(vsync), if tearing && !vsync { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) })
}

/// The DXGI colour space of a picture in a 10-bit session, from what the decoder reported (Media Foundation's numbers). Not stated: BT.2020 limited
/// range, gamma 2.2, which is what the 10-bit announce asks the host for (also for an 8-bit picture the host sent after all). Nominal range 0_255 is
/// full range; anything else is studio range.
fn stream_colour_space(c: Colour) -> DXGI_COLOR_SPACE_TYPE {
    let full = c.range == MFNominalRange_0_255.0 as u32;
    let pq = c.transfer == MFVideoTransFunc_2084.0 as u32;
    let hlg = c.transfer == MFVideoTransFunc_HLG.0 as u32;
    let bt2020 = c.matrix == MFVideoTransferMatrix_BT2020_10.0 as u32 || c.matrix == MFVideoTransferMatrix_BT2020_12.0 as u32 || c.primaries == MFVideoPrimaries_BT2020.0 as u32 || (c.matrix == 0 && c.primaries == 0);
    if bt2020 {
        // DXGI has no full-range PQ YCbCr type: PQ is studio range here.
        match (pq, full) {
            (true, _) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020,
            (false, false) if hlg => DXGI_COLOR_SPACE_YCBCR_STUDIO_GHLG_TOPLEFT_P2020, // HLG has only top-left chroma siting types
            (false, true) if hlg => DXGI_COLOR_SPACE_YCBCR_FULL_GHLG_TOPLEFT_P2020,
            (false, false) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020,
            (false, true) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020,
        }
    } else if c.matrix == MFVideoTransferMatrix_BT601.0 as u32 {
        if full { DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601 } else { DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601 }
    } else if full {
        DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709
    } else {
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
    }
}

struct GpuSet {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
    issued: bool,
}

struct GpuTimer {
    sets: Vec<GpuSet>,
    us: Vec<u32>,
}

pub struct Window {
    hwnd: HWND,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// The stream size the video processor is set up for, and the swap chain's size.
    stream: (u32, u32),
    size: (u32, u32),
    /// The windowed placement while fullscreen.
    windowed: Option<WINDOWPLACEMENT>,
    /// Present with sync interval 1 (waits for the refresh) instead of 0 (default).
    vsync: bool,
    /// The flags the swap chain was made with (`swap_flags`); `ResizeBuffers` repeats them.
    flags: i32,
    tearing: bool,
    /// A 10-bit session (`PresentOpts::ten_bit`): EVERY picture, P010 or NV12, goes through the `...ColorSpace1` calls (an 8-bit picture the host sent after all must not
    /// keep the BT.2020 stream colour space, nor get the legacy BT.709 one). Off: the legacy calls of `processor`, as always.
    ten_bit: bool,
    /// `PresentOpts::full_range`; `resize` makes the processor again with it.
    full_range: bool,
    /// The stream colour space and picture format last given to the video processor in a 10-bit session; None until then and after a new processor.
    stream_cs: Option<(DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT)>,
    /// The frame-latency waitable object: a handle we own and close in `Drop` (Microsoft's documentation says so).
    waitable: Option<HANDLE>,
    gpu_timer: Option<GpuTimer>,
    /// The stats overlay, only while shown (`set_overlay`); None costs nothing per frame.
    overlay: Option<super::overlay::Overlay>,
}

/// The legacy stream colour space bit field (see `processor`): BT.709 (matrix bit 2) and nominal range in bits 4-5, 1 = 16-235 and 2 = 0-255 (D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE).
fn stream_colour_bits(full_range: bool) -> u32 {
    1 << 2 | (if full_range { 2 } else { 1 }) << 4
}

fn processor(vd: &ID3D11VideoDevice, vc: &ID3D11VideoContext, stream: (u32, u32), out: (u32, u32), full_range: bool) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)> {
    unsafe {
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            InputWidth: stream.0,
            InputHeight: stream.1,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            OutputWidth: out.0,
            OutputHeight: out.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = vd.CreateVideoProcessorEnumerator(&content)?;
        let processor = vd.CreateVideoProcessor(&enumerator, 0)?;
        // Colour spaces as bit fields: usage:1 rgb_range:1 ycbcr_matrix:1 xvycc:1 nominal_range:2.
        // The stream is BT.709 (matrix bit set), limited (nominal range 1) or full range (2) as announced; the back buffer is full-range RGB.
        vc.VideoProcessorSetStreamColorSpace(&processor, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: stream_colour_bits(full_range) });
        vc.VideoProcessorSetOutputColorSpace(&processor, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
        // What the picture does not cover (the letterbox bars) is black.
        let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
        vc.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
        Ok((enumerator, processor))
    }
}

/// The first monitor that is not the primary one: its full and work rectangles (physical pixels, virtual-desktop
/// coordinates) and its current refresh rate. Never hard-coded: the layout is whatever Windows says now.
pub struct Monitor {
    pub full: RECT,
    pub work: RECT,
    pub refresh_hz: u32,
}

pub fn secondary_monitor() -> Result<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        (*(list.0 as *mut Vec<HMONITOR>)).push(m);
        true.into()
    }
    unsafe {
        let mut all: Vec<HMONITOR> = Vec::new();
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut _ as isize));
        for m in all {
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(m, &mut mi as *mut _ as *mut MONITORINFO).as_bool() || mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 {
                continue;
            }
            let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            let refresh_hz = if EnumDisplaySettingsW(windows::core::PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() { dm.dmDisplayFrequency } else { 0 };
            return Ok(Monitor { full: mi.monitorInfo.rcMonitor, work: mi.monitorInfo.rcWork, refresh_hz });
        }
        Err("no secondary monitor: --monitor secondary needs a second display".into())
    }
}

impl Window {
    /// Opens the window (shown without taking focus) on the decoder's device, for a stream of `width` x `height`: the
    /// client area is that size in physical pixels, scaled down to fit the work area when it does not. The window is
    /// resizable and the picture keeps its aspect ratio.
    pub fn new(decoder: &Decoder, width: u32, height: u32) -> Result<Window> {
        Self::create(decoder, width, height, false, PresentOpts::default())
    }

    /// `new` with the window CREATED topmost (benchmark mode): Windows has ignored a later `SetWindowPos` topmost request
    /// while the user's maximised window had the focus, but not the style given at creation.
    pub fn new_topmost(decoder: &Decoder, width: u32, height: u32) -> Result<Window> {
        Self::create(decoder, width, height, true, PresentOpts::default())
    }

    /// `new` with the latency experiments of `opts`.
    pub fn with_options(decoder: &Decoder, width: u32, height: u32, opts: PresentOpts) -> Result<Window> {
        Self::create(decoder, width, height, false, opts)
    }

    /// `new_topmost` with the latency experiments of `opts`.
    pub fn new_topmost_with(decoder: &Decoder, width: u32, height: u32, opts: PresentOpts) -> Result<Window> {
        Self::create(decoder, width, height, true, opts)
    }

    fn create(decoder: &Decoder, width: u32, height: u32, topmost: bool, opts: PresentOpts) -> Result<Window> {
        unsafe {
            // Per-monitor v2: Windows does not stretch the window on a scaled monitor.
            if let Err(e) = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) {
                eprintln!("DPI awareness not set (already set by the process, or refused): {e}");
            }
            let hinst = GetModuleHandleW(None)?;
            let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("solclient"), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
            RegisterClassW(&class); // 0 when already registered by an earlier window; CreateWindowExW then still works
            CLOSED.store(false, Ordering::Relaxed);
            TOGGLE.store(false, Ordering::Relaxed);
            STATS.store(false, Ordering::Relaxed);
            WANT_FULLSCREEN.store(0, Ordering::Relaxed);
            // `place` centres the window on the monitor it was created on, so a secondary monitor is chosen here.
            let (x, y) = if opts.secondary { let m = secondary_monitor()?; (m.work.left + 50, m.work.top + 50) } else { (CW_USEDEFAULT, CW_USEDEFAULT) };
            let hwnd = CreateWindowExW(if topmost { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) }, w!("solclient"), w!("solclient"), STYLE, x, y, 640, 480, None, None, Some(hinst.into()), None)?;
            let shown = Self::place(hwnd, (width, height)).and_then(|()| {
                let mut c = RECT::default();
                GetClientRect(hwnd, &mut c)?;
                let size = ((c.right - c.left) as u32, (c.bottom - c.top) as u32);
                CLIENT.store(pack(size), Ordering::Relaxed);
                *capture() = Capture::new(size, (width, height));
                if !opts.hidden {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                Self::graphics(decoder, hwnd, (width, height), size, opts)
            });
            shown.inspect_err(|_| {
                let _ = DestroyWindow(hwnd);
            })
        }
    }

    /// Sizes and centres the (hidden) window on the work area of the monitor it is on, at that monitor's DPI.
    unsafe fn place(hwnd: HWND, stream: (u32, u32)) -> Result<()> {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi).ok()?;
        let work = mi.rcWork;
        let (frame_w, frame_h) = Self::frame(hwnd);
        let max = ((work.right - work.left - frame_w).max(1) as u32, (work.bottom - work.top - frame_h).max(1) as u32);
        let (cw, ch) = initial_client(stream, max);
        let (w, h) = (cw as i32 + frame_w, ch as i32 + frame_h);
        SetWindowPos(hwnd, None, work.left + (work.right - work.left - w) / 2, work.top + (work.bottom - work.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE)?;
        Ok(())
    }

    /// Moves the window to the top-left at work-area row `top`, above all other windows, and shrinks it to the space below,
    /// so the top of the screen stays free (the benchmark pattern lives there). The picture is letterboxed, so a smaller window is fine.
    pub fn park_below(&self, top: i32) -> Result<()> {
        unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let mut r = RECT::default();
            if !GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi).as_bool() || GetWindowRect(self.hwnd, &mut r).is_err() {
                return Err("park_below: no monitor or window rectangle".into());
            }
            let (x, y) = (mi.rcWork.left, mi.rcWork.top + top);
            let (w, h) = ((r.right - r.left).min(mi.rcWork.right - x), (r.bottom - r.top).min(mi.rcWork.bottom - y));
            // Topmost: a screen grab of the benchmark (examples/bench_grab.rs) must see this window, not another one above it.
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE)?;
            if self.topmost() {
                return Ok(());
            }
            let (vis, icon, zoom) = (IsWindowVisible(self.hwnd).as_bool(), IsIconic(self.hwnd).as_bool(), IsZoomed(self.hwnd).as_bool());
            Err(format!("park_below: SetWindowPos succeeded but the window is not topmost (ex-style {:#x}, visible {vis}, iconic {icon}, zoomed {zoom}, rect {x},{y} {w}x{h})", GetWindowLongW(self.hwnd, GWL_EXSTYLE)).into())
        }
    }

    /// Whether the window has the topmost extended style.
    pub fn topmost(&self) -> bool {
        unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
    }

    /// Puts the topmost state back if something cleared it (a window that was never activated can lose its z-order);
    /// true when it had been lost. Benchmark mode calls this from the owning thread about twice a second.
    pub fn reassert_topmost(&self) -> bool {
        if self.topmost() {
            return false;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        true
    }

    /// Whether Windows considers the window hung (its thread has not pumped messages for about 5 s: it is then ghosted).
    pub fn hung(&self) -> bool {
        unsafe { IsHungAppWindow(self.hwnd).as_bool() }
    }

    /// Present waits for the refresh (sync interval 1) instead of returning at once.
    pub fn set_vsync(&mut self, on: bool) {
        self.vsync = on;
    }

    /// What the title bar and borders add to the client size, at the window's DPI.
    unsafe fn frame(hwnd: HWND) -> (i32, i32) {
        let mut r = RECT::default();
        let _ = AdjustWindowRectExForDpi(&mut r, STYLE, false, WINDOW_EX_STYLE(0), GetDpiForWindow(hwnd));
        (r.right - r.left, r.bottom - r.top)
    }

    unsafe fn graphics(decoder: &Decoder, hwnd: HWND, stream: (u32, u32), size: (u32, u32), opts: PresentOpts) -> Result<Window> {
        let device = decoder.device.clone();
        let ctx = device.GetImmediateContext()?;
        let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        let mut allow = BOOL(0);
        let supported = factory.cast::<IDXGIFactory5>().is_ok_and(|f| f.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &mut allow as *mut BOOL as *mut _, 4).is_ok() && allow.as_bool());
        if opts.tearing && !supported {
            eprintln!("tearing requested but this system does not support DXGI_FEATURE_PRESENT_ALLOW_TEARING: presenting without it");
        }
        let flags = swap_flags(opts, supported);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: flags as u32,
            ..Default::default()
        };
        let swap = factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?;
        let waitable = if opts.waitable {
            let s2: IDXGISwapChain2 = swap.cast()?;
            s2.SetMaximumFrameLatency(1)?;
            Some(s2.GetFrameLatencyWaitableObject())
        } else {
            None
        };
        factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?; // Alt+Enter is ours: borderless, never DXGI's exclusive mode
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_ctx: ID3D11VideoContext = ctx.cast()?;
        let (enumerator, processor) = processor(&video_device, &video_ctx, stream, size, opts.full_range)?;
        Ok(Window { hwnd, device, ctx, swap, video_device, video_ctx, enumerator, processor, stream, size, windowed: None, vsync: false, flags, tearing: flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 != 0, ten_bit: opts.ten_bit, full_range: opts.full_range, stream_cs: None, waitable, gpu_timer: None, overlay: None })
    }

    /// Whether tearing was asked for and the system granted it (the swap chain has the flag).
    pub fn tearing_granted(&self) -> bool {
        self.tearing
    }

    /// Whether a frame may be queued now without `Present` having to wait for the display: always true without
    /// `PresentOpts::waitable`; with it, a zero-timeout wait on the swap chain's waitable object (which takes the
    /// signal, so call it once per frame you are about to draw). Never blocks.
    pub fn ready(&self) -> bool {
        self.waitable.is_none_or(|h| unsafe { WaitForSingleObject(h, 0) } == WAIT_OBJECT_0)
    }

    /// Waits on the waitable object for at most `ms` (taking the signal when it comes), but wakes for any window message or
    /// input too: `Slot` (signalled), `Input` (a message is waiting: the caller runs a normal turn, then waits again) or
    /// `Timeout`. `Timeout` at once without a waitable swap chain. 20 ms is a little over a 60 Hz refresh.
    pub fn wait_ready(&self, ms: u32) -> Waited {
        let Some(h) = self.waitable else { return Waited::Timeout };
        match unsafe { MsgWaitForMultipleObjectsEx(Some(&[h]), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) } {
            WAIT_OBJECT_0 => Waited::Slot,
            r if r.0 == WAIT_OBJECT_0.0 + 1 => Waited::Input,
            _ => Waited::Timeout,
        }
    }

    pub fn is_waitable(&self) -> bool {
        self.waitable.is_some()
    }

    /// Borderless fullscreen now (instead of after Alt+Enter), before the first frame, so DWM can promote the swap chain
    /// to independent flip. Independent flip needs: a flip-model swap chain (it is); a window that covers the monitor
    /// exactly (this is that), with no other window above any part of it (a topmost window, an overlay or the bench pattern
    /// strip drawn over it would stop it) and a back buffer of the monitor's size and a format the display can scan out
    /// (B8G8R8A8: yes). The letterboxed picture is part of the back buffer, so a stream of another aspect still qualifies.
    /// Never exclusive fullscreen: DXGI's own Alt+Enter is off. Whether Windows did promote it is not asked here.
    /// Caution for any comparison: the window is shown without activation (`SW_SHOWNOACTIVATE`) and a window that was
    /// never activated may stay below the topmost taskbar, which keeps DWM composing it. A "no gain" result from
    /// `--fullscreen` (with or without tearing) is therefore not valid until independent flip is confirmed from outside
    /// (PresentMon's present mode column, or the DWM overlay test mode); activation behaviour was left as it is.
    pub fn enter_fullscreen(&mut self) {
        if !self.is_fullscreen() {
            self.toggle_fullscreen();
        }
    }

    /// Handles window messages; false once the window was closed (close button, or Esc while it has focus).
    pub fn pump(&mut self) -> bool {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        let (want, minimised) = (WANT_FULLSCREEN.load(Ordering::Relaxed), unsafe { IsIconic(self.hwnd) }.as_bool());
        let change = fullscreen_change(self.is_fullscreen(), want, minimised);
        if !minimised {
            let _ = WANT_FULLSCREEN.compare_exchange(want, 0, Ordering::Relaxed, Ordering::Relaxed); // a wish made meanwhile stays
        }
        if TOGGLE.swap(false, Ordering::Relaxed) || change {
            self.toggle_fullscreen();
        }
        !CLOSED.load(Ordering::Relaxed)
    }

    /// The input packets captured since the last call (see `Capture`).
    pub fn take_input(&self) -> Vec<Vec<u8>> {
        let mut c = capture();
        feed_hook_keys(&mut c);
        c.take()
    }

    /// The stats overlay is wanted (Ctrl+Alt+S, or `play --stats` through `set_stats_wanted`).
    pub fn stats_wanted(&self) -> bool {
        STATS.load(Ordering::Relaxed)
    }

    pub fn set_stats_wanted(&self, on: bool) {
        STATS.store(on, Ordering::Relaxed);
    }

    /// Shows the overlay with this text (made on the first call), or None drops it and everything it holds.
    pub fn set_overlay(&mut self, text: Option<&str>) {
        let Some(text) = text else {
            self.overlay = None;
            return;
        };
        let made = match self.overlay.take() {
            Some(o) => Ok(o),
            None => super::overlay::Overlay::new(),
        };
        match made.and_then(|mut o| o.set_text(text).map(|()| o)) {
            Ok(o) => self.overlay = Some(o),
            Err(e) => {
                eprintln!("stats overlay failed, turned off: {e}");
                STATS.store(false, Ordering::Relaxed);
            }
        }
    }

    /// `play --capture-mouse`: the mouse is captured when the window first has the focus (never takes it); at once if it has it.
    pub fn arm_mouse_capture(&self) {
        unsafe { arm_capture(self.hwnd) }
    }

    /// `play --reverse-scroll --swap-mouse-buttons --mouse absolute` (see `Capture::configure`). Before the first message is read, so the cursor needs no carrying out.
    pub fn set_mouse_options(&self, reverse_scroll: bool, swap_buttons: bool, absolute: bool) {
        capture().configure(reverse_scroll, swap_buttons, absolute);
    }

    /// Esc closes the window only without `--send-input`; see `Capture::esc_closes`.
    pub fn set_esc_closes(&self, on: bool) {
        capture().esc_closes = on;
    }

    /// The host announced pen and touch support (SPEC input 5, feature flag 0x01): only then are touch and pen sent.
    pub fn set_touch(&self, on: bool) {
        capture().touch.on = on;
    }

    /// Key and button ups for everything still down, as when the window loses focus.
    pub fn release_input(&self) {
        capture().release_all();
    }

    /// Posts a window message to this window only (for tests; no input goes anywhere else).
    pub fn post_message(&self, msg: u32, w: usize, l: isize) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), msg, WPARAM(w), LPARAM(l));
        }
    }

    /// The size in pixels of the monitor the window is on.
    pub fn monitor_size(&self) -> (u32, u32) {
        unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
            ((mi.rcMonitor.right - mi.rcMonitor.left) as u32, (mi.rcMonitor.bottom - mi.rcMonitor.top) as u32)
        }
    }

    /// The window's raw HWND value.
    pub fn hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// The client area changed since the last `draw`: the caller redraws the last picture at the new size.
    pub fn resized(&self) -> bool {
        CLIENT.load(Ordering::Relaxed) != pack(self.size)
    }

    /// The window is the foreground window (controllers drive the host only then).
    pub fn foreground(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd }
    }

    pub fn is_fullscreen(&self) -> bool {
        self.windowed.is_some()
    }

    /// Borderless fullscreen on the monitor the window is on, and back to the remembered windowed placement. No mode switch.
    fn toggle_fullscreen(&mut self) {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
            if let Some(placement) = self.windowed.take() {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, style | STYLE.0 as isize);
                // SetWindowPlacement shows with its showCmd: a normal window would be activated, so show it without.
                let placement = WINDOWPLACEMENT { showCmd: if !IsWindowVisible(self.hwnd).as_bool() { SW_HIDE.0 as u32 } else if placement.showCmd == SW_SHOWNORMAL.0 as u32 { SW_SHOWNOACTIVATE.0 as u32 } else { placement.showCmd }, ..placement }; // a hidden window stays hidden
                let _ = SetWindowPlacement(self.hwnd, &placement);
                let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
                return;
            }
            let mut placement = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetWindowPlacement(self.hwnd, &mut placement).is_err() || !GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return;
            }
            self.windowed = Some(placement);
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, style & !(STYLE.0 as isize));
            let r = mi.rcMonitor;
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOACTIVATE);
        }
    }

    /// Posts the message the keyboard makes for Alt+Enter, to this window only (for tests; no input goes anywhere else).
    pub fn post_alt_enter(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_SYSKEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(1 << 29 | 1));
        }
    }

    /// Resizes the windowed client area, as dragging the border would. Does nothing while fullscreen.
    pub fn set_client_size(&self, width: u32, height: u32) {
        unsafe {
            if self.is_fullscreen() {
                return;
            }
            let (fw, fh) = Self::frame(self.hwnd);
            let _ = SetWindowPos(self.hwnd, None, 0, 0, width as i32 + fw, height as i32 + fh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Sizes the client area like `set_client_size` and centres the window on the work area of the monitor it is on (the lab demo's
    /// 1280x720 window); `set_client_size` itself keeps the position, so this does both in one `SetWindowPos`.
    pub fn centre_client(&self, width: u32, height: u32) {
        unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if self.is_fullscreen() || !GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi).as_bool() {
                return;
            }
            let (fw, fh) = Self::frame(self.hwnd);
            let (w, h, work) = (width as i32 + fw, height as i32 + fh, mi.rcWork);
            let _ = SetWindowPos(self.hwnd, None, work.left + (work.right - work.left - w) / 2, work.top + (work.bottom - work.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// The swap chain follows the client area; the video processor is made again for the new output size.
    unsafe fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        if let Some(o) = &mut self.overlay {
            o.release_target();
        }
        self.ctx.ClearState();
        self.ctx.Flush();
        self.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(self.flags))?;
        if self.waitable.is_some() {
            self.swap.cast::<IDXGISwapChain2>()?.SetMaximumFrameLatency(1)?; // not documented to survive a resize: say it again (the handle stays)
        }
        (self.enumerator, self.processor) = processor(&self.video_device, &self.video_ctx, self.stream, size, self.full_range)?;
        self.stream_cs = None; // a new processor has the default colour spaces
        self.size = size;
        Ok(())
    }

    /// Converts and scales the picture into the back buffer. Nothing shows until `flip`.
    pub fn draw(&mut self, p: &Picture) -> Result<()> {
        unsafe {
            let want = CLIENT.load(Ordering::Relaxed);
            if want != pack(self.size) {
                self.resize(((want >> 32) as u32, want as u32))?;
            }
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            if self.ten_bit {
                self.set_ten_bit_colour(p)?;
            }
            let input = self.input_view(p)?;
            let output = self.output_view(&back)?;
            // The texture can be padded: only the visible part is the source.
            let src = RECT { left: 0, top: 0, right: p.width as i32, bottom: p.height as i32 };
            self.video_ctx.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src));
            let dst = letterbox((p.width, p.height), self.size);
            self.video_ctx.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dst));
            let timed = self.gpu_begin();
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(Some(input)), ..Default::default() }];
            let blt = self.video_ctx.VideoProcessorBlt(&self.processor, &output, 0, &streams);
            self.gpu_end(timed);
            // The stats go on after the picture, before Present; a failed overlay is turned off, never the stream.
            if let Some(o) = &mut self.overlay {
                if let Err(e) = o.draw(&back) {
                    eprintln!("stats overlay failed, turned off: {e}");
                    self.overlay = None;
                    STATS.store(false, Ordering::Relaxed);
                }
            }
            // The struct field is ManuallyDrop: release the input view ourselves, or one leaks per frame.
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            blt?;
            Ok(())
        }
    }

    /// 10-bit session: the video processor reads the picture (P010, or NV12 when the host sent 8-bit) in the colour space the decoder reported and writes the
    /// 8-bit SDR back buffer (full-range RGB, BT.709 primaries, gamma 2.2). Set when the colour space or the format changes; the processor's own conversion
    /// does the rest. Without `ten_bit` the legacy colour space calls of `processor` stay.
    unsafe fn set_ten_bit_colour(&mut self, p: &Picture) -> Result<()> {
        let cs = stream_colour_space(p.colour);
        let format = if p.bit_depth > 8 { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 };
        if self.stream_cs == Some((cs, format)) {
            return Ok(());
        }
        let out = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        let en: ID3D11VideoProcessorEnumerator1 = self.enumerator.cast().map_err(|e| format!("10-bit needs Windows 10 or later (no ID3D11VideoProcessorEnumerator1): {e}"))?;
        let vc: ID3D11VideoContext1 = self.video_ctx.cast().map_err(|e| format!("10-bit needs Windows 10 or later (no ID3D11VideoContext1): {e}"))?;
        if !en.CheckVideoProcessorFormatConversion(format, cs, DXGI_FORMAT_B8G8R8A8_UNORM, out)?.as_bool() {
            return Err(format!("this GPU's video processor cannot convert {format:?} in colour space {} to the 8-bit back buffer", cs.0).into());
        }
        vc.VideoProcessorSetStreamColorSpace1(&self.processor, 0, cs);
        vc.VideoProcessorSetOutputColorSpace1(&self.processor, out);
        self.stream_cs = Some((cs, format));
        Ok(())
    }

    /// Starts timing the next blit on the GPU (`set_gpu_timing`): returns the query set in use, None when timing is off or
    /// every set still waits to be read. Earlier sets are read first, without flushing.
    unsafe fn gpu_begin(&mut self) -> Option<usize> {
        let t = self.gpu_timer.as_mut()?;
        for set in t.sets.iter_mut().filter(|s| s.issued) {
            let (mut d, mut a, mut b) = (D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default(), 0u64, 0u64);
            let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;
            // S_FALSE (not finished) is a success code too and leaves the buffers untouched: zero means "not yet".
            let size = std::mem::size_of_val(&d) as u32;
            let got = [
                self.ctx.GetData(&set.disjoint, Some(&mut d as *mut _ as *mut _), size, flags),
                self.ctx.GetData(&set.start, Some(&mut a as *mut _ as *mut _), 8, flags),
                self.ctx.GetData(&set.end, Some(&mut b as *mut _ as *mut _), 8, flags),
            ];
            if got.iter().any(|r| r.is_err()) {
                set.issued = false; // a failed query set is freed, the reading is lost
                continue;
            }
            let done = d.Frequency > 0 && a > 0 && b > 0;
            if done {
                set.issued = false;
                if !d.Disjoint.as_bool() && d.Frequency > 0 {
                    t.us.push((b.saturating_sub(a) as u128 * 1_000_000 / u128::from(d.Frequency)) as u32);
                }
            }
        }
        let i = t.sets.iter().position(|s| !s.issued)?;
        let set = &mut t.sets[i];
        set.issued = true;
        self.ctx.Begin(&set.disjoint);
        self.ctx.End(&set.start);
        Some(i)
    }

    unsafe fn gpu_end(&mut self, set: Option<usize>) {
        if let (Some(i), Some(t)) = (set, self.gpu_timer.as_ref()) {
            self.ctx.End(&t.sets[i].end);
            self.ctx.End(&t.sets[i].disjoint);
        }
    }

    /// Times every video processor blit on the GPU (`--display-stats`): two timestamps inside a disjoint query, read a few
    /// frames later, so the CPU never waits. `gpu_blit_us` returns the finished readings.
    pub fn set_gpu_timing(&mut self) -> Result<()> {
        let mk = |q: D3D11_QUERY| -> Result<ID3D11Query> {
            let mut out = None;
            unsafe { self.device.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut out))? };
            Ok(out.ok_or("no query")?)
        };
        let sets = (0..4).map(|_| Ok(GpuSet { disjoint: mk(D3D11_QUERY_TIMESTAMP_DISJOINT)?, start: mk(D3D11_QUERY_TIMESTAMP)?, end: mk(D3D11_QUERY_TIMESTAMP)?, issued: false })).collect::<Result<Vec<_>>>()?;
        self.gpu_timer = Some(GpuTimer { sets, us: Vec::new() });
        Ok(())
    }

    pub fn gpu_blit_us(&self) -> &[u32] {
        self.gpu_timer.as_ref().map_or(&[], |t| &t.us)
    }

    /// The processor's input view of `p`'s texture slice (made per frame: caching them, and the output view, measured no gain).
    unsafe fn input_view(&self, p: &Picture) -> Result<ID3D11VideoProcessorInputView> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: p.index } },
        };
        let mut view = None;
        self.video_device.CreateVideoProcessorInputView(&p.texture, &self.enumerator, &desc, Some(&mut view))?;
        Ok(view.ok_or("no input view")?)
    }

    /// The processor's output view of the back buffer (made per frame).
    unsafe fn output_view(&self, back: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorOutputView> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } } };
        let mut view = None;
        self.video_device.CreateVideoProcessorOutputView(back, &self.enumerator, &desc, Some(&mut view))?;
        Ok(view.ok_or("no output view")?)
    }

    /// The swap chain, for the display statistics (`win::display`).
    pub(super) fn swap(&self) -> &IDXGISwapChain1 {
        &self.swap
    }

    /// The device and its immediate context, for the GPU event queries (`win::display`).
    pub(super) fn gpu(&self) -> (&ID3D11Device, &ID3D11DeviceContext) {
        (&self.device, &self.ctx)
    }

    /// Shows what `draw` put in the back buffer. Sync interval 0 (1 with `set_vsync`): no waiting for vblank; windowed, DWM still composes
    /// (no tearing without ALLOW_TEARING) and a newer present replaces a queued one.
    pub fn flip(&self) -> Result<()> {
        let (sync, flags) = present_args(self.vsync, self.tearing);
        unsafe { self.swap.Present(sync, flags).ok()? };
        Ok(())
    }

    /// Writes the back buffer, as drawn and not yet flipped, to a 24-bit BMP.
    pub fn screenshot(&self, path: &std::path::Path) -> Result<()> {
        unsafe {
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            back.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.ok_or("no staging texture")?;
            self.ctx.CopyResource(&staging, &back);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let bgra = std::slice::from_raw_parts(m.pData as *const u8, m.RowPitch as usize * desc.Height as usize);
            let file = bmp(desc.Width, desc.Height, bgra, m.RowPitch as usize);
            self.ctx.Unmap(&staging, 0);
            std::fs::write(path, file)?;
            Ok(())
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            // A capture ends with the window, whatever way it ends (this also runs while unwinding).
            let acts = {
                let mut c = capture();
                c.release_mouse();
                c.mouse_actions()
            };
            apply_cursor(self.hwnd, &acts);
            super::syskeys::capture_ended(); // the panic guard: no hook outlives the window
            if let Some(h) = self.waitable.take() {
                let _ = CloseHandle(h);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// A 24-bit BMP from BGRA rows `stride` bytes apart: bottom-up rows, each padded to a multiple of 4 bytes.
pub fn bmp(width: u32, height: u32, bgra: &[u8], stride: usize) -> Vec<u8> {
    let row = (width as usize * 3).div_ceil(4) * 4;
    let image = row * height as usize;
    let mut f = Vec::with_capacity(54 + image);
    f.extend(b"BM");
    f.extend((54 + image as u32).to_le_bytes());
    f.extend([0u8; 4]);
    f.extend(54u32.to_le_bytes());
    f.extend(40u32.to_le_bytes());
    f.extend(width.to_le_bytes());
    f.extend(height.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(24u16.to_le_bytes());
    f.extend([0u8; 4]); // no compression
    f.extend((image as u32).to_le_bytes());
    f.extend(2835u32.to_le_bytes()); // 72 dpi
    f.extend(2835u32.to_le_bytes());
    f.extend([0u8; 8]); // palette
    for y in (0..height as usize).rev() {
        let line = &bgra[y * stride..][..width as usize * 4];
        f.extend(line.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        f.resize(f.len() + row - width as usize * 3, 0);
    }
    f
}

/// `slot::Handle::set_stats`: the same flag Ctrl+Alt+S flips.
pub fn set_stats(on: bool) {
    STATS.store(on, Ordering::Relaxed);
}

pub fn stats_on() -> bool {
    STATS.load(Ordering::Relaxed)
}

/// `slot::Handle::set_fullscreen`: the stream's window thread does it at its next `pump` (Alt+Enter's own toggle), and nothing when it already is so.
pub fn want_fullscreen(on: bool) {
    WANT_FULLSCREEN.store(if on { 1 } else { 2 }, Ordering::Relaxed);
}

/// `slot::Handle::set_mouse_capture`: posts the private message to the window `hwnd`; Err when it is gone.
pub fn post_mouse_capture(hwnd: isize, on: bool) -> Result<()> {
    unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_MOUSE_CAPTURE, WPARAM(MOUSE_MAGIC + usize::from(on)), LPARAM(MOUSE_MAGIC_L)) }.map_err(|e| format!("the stream window is gone: {e}").into())
}

#[cfg(test)]
mod tests {
    use super::{bmp, fullscreen_change, initial_client, letterbox, present_args, stream_colour_bits, stream_colour_space, swap_flags, Colour, PresentOpts};
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;

    #[test]
    fn a_fullscreen_wish_toggles_only_when_it_changes_something() {
        assert!(fullscreen_change(false, 1, false) && fullscreen_change(true, 2, false));
        assert!(!fullscreen_change(true, 1, false) && !fullscreen_change(false, 2, false) && !fullscreen_change(false, 0, false) && !fullscreen_change(true, 0, false) && !fullscreen_change(true, 7, false));
        assert!(!fullscreen_change(false, 1, true) && !fullscreen_change(true, 2, true), "a minimised window waits");
    }

    fn rect(r: windows::Win32::Foundation::RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn letterbox_keeps_the_aspect_ratio_and_centres() {
        assert_eq!(rect(letterbox((1280, 720), (1280, 720))), (0, 0, 1280, 720));
        assert_eq!(rect(letterbox((1280, 720), (2560, 1440))), (0, 0, 2560, 1440));
        assert_eq!(rect(letterbox((1280, 720), (800, 600))), (0, 75, 800, 525)); // bars above and below
        assert_eq!(rect(letterbox((1280, 720), (1920, 800))), (249, 0, 1671, 800)); // bars left and right
        assert_eq!(rect(letterbox((1280, 720), (100, 1))), (49, 0, 50, 1)); // never outside, even when tiny
        assert_eq!(rect(letterbox((0, 0), (640, 480))), (0, 0, 640, 480)); // no picture size: fill
    }

    #[test]
    fn the_window_opens_at_the_stream_size_or_scaled_down_to_fit() {
        assert_eq!(initial_client((1280, 720), (1900, 1000)), (1280, 720));
        assert_eq!(initial_client((1280, 720), (1280, 720)), (1280, 720));
        assert_eq!(initial_client((1920, 1080), (1500, 1000)), (1500, 843));
        assert_eq!(initial_client((1280, 720), (2000, 500)), (888, 500));
    }

    #[test]
    fn swap_flags_and_present_arguments_follow_the_options() {
        let (tear, wait) = (DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0);
        let o = |tearing, waitable| PresentOpts { tearing, waitable, ..Default::default() };
        assert_eq!(swap_flags(o(false, false), true), 0, "no tearing, waitable off: no flags");
        assert_eq!(swap_flags(o(true, false), true), tear);
        assert_eq!(swap_flags(o(true, false), false), 0, "not supported: no flag");
        assert_eq!(swap_flags(o(true, true), true), tear | wait);
        assert_eq!(swap_flags(o(false, true), false), wait);
        assert_eq!(present_args(false, false), (0, DXGI_PRESENT(0)));
        assert_eq!(present_args(false, true), (0, DXGI_PRESENT_ALLOW_TEARING));
        assert_eq!(present_args(true, true), (1, DXGI_PRESENT(0)), "tearing needs sync interval 0");
    }

    #[test]
    fn the_legacy_stream_colour_space_is_bt709_with_the_announced_range() {
        // D3D11_VIDEO_PROCESSOR_COLOR_SPACE: matrix bit 2 set (BT.709), nominal range in bits 4-5: 1 = 16-235, 2 = 0-255. Limited stays what it always was.
        assert_eq!((stream_colour_bits(false), stream_colour_bits(true)), (0b01_0100, 0b10_0100));
        assert!(!PresentOpts::default().full_range, "recorded streams are limited range");
    }

    #[test]
    fn the_ten_bit_colour_space_follows_what_the_decoder_reports() {
        let c = |primaries, transfer, matrix, range| Colour { primaries, transfer, matrix, range };
        // BT.2020 limited, gamma 2.2 (primaries 9, matrix 4, range 2): what the 10-bit announce asks for, and the answer when nothing is stated.
        assert_eq!(stream_colour_space(c(9, 0, 4, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020);
        assert_eq!(stream_colour_space(Colour::default()), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020);
        assert_eq!(stream_colour_space(c(9, 15, 4, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020, "PQ");
        assert_eq!(stream_colour_space(c(9, 0, 4, 1)), DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020);
        assert_eq!(stream_colour_space(c(9, 0, 5, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020, "BT.2020 12-bit matrix");
        assert_eq!(stream_colour_space(c(9, 16, 4, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_GHLG_TOPLEFT_P2020, "HLG");
        // Stated BT.709 and BT.601 win over the default.
        assert_eq!(stream_colour_space(c(2, 5, 1, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        assert_eq!(stream_colour_space(c(2, 5, 1, 1)), DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709);
        assert_eq!(stream_colour_space(c(6, 6, 2, 2)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601);
        assert_eq!(stream_colour_space(c(0, 0, 1, 0)), DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, "only the matrix stated");
    }

    #[test]
    fn bmp_header_and_row_padding() {
        // 3 x 2: a row is 9 bytes, padded to 12. BGRA stride 16 (4 spare bytes per row).
        let mut src = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                src.extend([x, y, 9, 255]);
            }
            src.extend([0xEE; 4]);
        }
        let f = bmp(3, 2, &src, 16);
        assert_eq!(f.len(), 54 + 24);
        assert_eq!(&f[..2], b"BM");
        let u32_at = |i: usize| u32::from_le_bytes(f[i..i + 4].try_into().unwrap());
        assert_eq!((u32_at(2), u32_at(10), u32_at(14), u32_at(18), u32_at(22), u32_at(34)), (78, 54, 40, 3, 2, 24));
        assert_eq!(u16::from_le_bytes([f[26], f[27]]), 1);
        assert_eq!(u16::from_le_bytes([f[28], f[29]]), 24);
        // Bottom row (y = 1) first, then its 3 padding bytes; then y = 0.
        assert_eq!(&f[54..66], &[0, 1, 9, 1, 1, 9, 2, 1, 9, 0, 0, 0]);
        assert_eq!(&f[66..78], &[0, 0, 9, 1, 0, 9, 2, 0, 9, 0, 0, 0]);
    }
}
