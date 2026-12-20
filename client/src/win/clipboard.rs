//! The Windows clipboard (text) and the thread that syncs it with the host while the stream window has the focus (`play --clipboard`, see clip.rs).
use crate::clip::{private, ClipSync, HostClip, Local, Text, MAX_BYTES};
use crate::http::Net;
use crate::{identity, serverinfo, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::core::{w, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow};

/// The real clipboard. `hwnd` owns it while we set it (SetClipboardData fails for an ownerless clipboard).
pub struct WinClip(pub isize);

/// Another program may hold the clipboard open for a moment.
fn open(hwnd: isize) -> Result<()> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(Some(HWND(hwnd as _))) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("the clipboard is held by another program".into())
}

/// The text's UTF-16 pointer and length up to the first NUL, never past the allocation. The block stays locked (the clipboard is open, nothing else frees it).
unsafe fn units(g: HGLOBAL) -> Option<(*const u16, usize)> {
    let p = GlobalLock(g) as *const u16;
    if p.is_null() {
        return None;
    }
    let max = GlobalSize(g) / 2;
    let n = (0..max).take_while(|&i| *p.add(i) != 0).count();
    let _ = GlobalUnlock(g);
    Some((p, n))
}

/// The clipboard is open: does its owner ask for it not to be monitored, uploaded or kept in the history (clip::private)?
unsafe fn private_marked() -> bool {
    let dword = |name: PCWSTR| {
        let f = RegisterClipboardFormatW(name);
        let h = GetClipboardData(f).ok().filter(|_| f != 0 && IsClipboardFormatAvailable(f).is_ok())?;
        let g = HGLOBAL(h.0);
        let p = GlobalLock(g) as *const u32;
        let v = (!p.is_null() && GlobalSize(g) >= 4).then(|| p.read_unaligned());
        let _ = GlobalUnlock(g);
        v
    };
    let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
    let excluded = exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok();
    private(excluded, dword(w!("CanUploadToCloudClipboard")), dword(w!("CanIncludeInClipboardHistory")))
}

impl Local for WinClip {
    fn seq(&self) -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn text(&mut self) -> Result<Text> {
        open(self.0)?;
        let text = unsafe {
            if private_marked() {
                Text::None
            } else {
                match GetClipboardData(CF_UNICODETEXT.0.into()) {
                    Ok(h) => units(HGLOBAL(h.0)).map_or(Text::None, |(p, n)| {
                        if n > MAX_BYTES {
                            Text::Big(n)
                        } else {
                            String::from_utf16(std::slice::from_raw_parts(p, n)).map_or(Text::None, Text::Some)
                        }
                    }),
                    Err(_) => Text::None,
                }
            }
        };
        unsafe { CloseClipboard() }.ok();
        Ok(text)
    }

    fn set(&mut self, text: &str) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        open(self.0)?;
        let set = (|| unsafe {
            EmptyClipboard()?;
            let g = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let p = GlobalLock(g) as *mut u16;
            if p.is_null() {
                let _ = GlobalFree(Some(g));
                return Err("GlobalLock failed".into());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(g);
            // On success the system owns the memory; on failure it is ours to free.
            SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(g.0))).inspect_err(|_| {
                let _ = GlobalFree(Some(g));
            })?;
            Ok(())
        })();
        unsafe { CloseClipboard() }.ok();
        set
    }
}

/// Sets the flag when dropped, also on a panic: the sync thread then ends.
pub struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Starts the sync thread for the stream window `hwnd`: it ends when the returned guard is dropped (the stream is over) or the window is gone.
/// Its own HTTPS connection, so the input and present threads never wait for the host. Any failure to start is one printed line; the stream goes on.
pub fn spawn(host: String, port: u16, state_dir: Option<std::path::PathBuf>, hwnd: isize) -> StopOnDrop {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        let started = (|| -> Result<(Net, String, ClipSync)> {
            let dir = state_dir.map_or_else(identity::home, Ok)?;
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            let info = serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng())?;
            Ok((net, uid, ClipSync::new(info.permission)?))
        })();
        let (mut net, uid, mut sync) = match started {
            Ok(s) => s,
            Err(e) => return eprintln!("clipboard sync is off: {e}"),
        };
        let mut was = false;
        while !stop.load(Ordering::Relaxed) && unsafe { IsWindow(Some(HWND(hwnd as _))) }.as_bool() {
            let fg = unsafe { GetForegroundWindow() } == HWND(hwnd as _);
            // The stream may have ended while the host was slow: no call after that.
            if fg != was && !stop.load(Ordering::Relaxed) {
                was = fg;
                sync.focus(fg, &mut WinClip(hwnd), &mut HostClip { net: &mut net, uniqueid: &uid });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    StopOnDrop(flag)
}
