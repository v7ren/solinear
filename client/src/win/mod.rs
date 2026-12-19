//! Windows front end: Media Foundation hardware decode, a Win32 window and D3D11 present, Opus decode, WASAPI output. No UI toolkit.
use crate::Result;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

pub mod audio_out;
pub mod bench;
pub mod capture;
pub mod clipboard;
pub mod decode;
pub mod display;
pub mod opus;
pub mod overlay;
pub mod pads;
mod pointer;
pub mod play;
pub mod present;
pub mod rawpads;
pub mod syskeys;
pub mod wav;

/// Pairs MFStartup with MFShutdown; keep it as the last field of what owns MFTs so they are released first.
pub(crate) struct MfStarted;

impl Drop for MfStarted {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub(crate) fn mf_start() -> Result<MfStarted> {
    unsafe {
        // Another COM mode already set on this thread is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    Ok(MfStarted)
}
