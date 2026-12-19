//! WASAPI shared-mode render on the default device: 48 kHz i16 in (stereo, or 5.1 / 7.1 as a WAVEFORMATEXTENSIBLE), whatever the device mix
//! format is out: AUTOCONVERTPCM makes the audio engine insert a channel matrixer and a sample rate converter (Microsoft: AUDCLNT_STREAMFLAGS_XXX),
//! so a device with fewer channels gets the mix-down from Windows.
use crate::audio::{PaceStats, Pacer};
use crate::Result;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

const RATE: u32 = 48_000;
/// Device buffer: room for the pacer's high mark with a margin; the latency is what is queued in it, not its size.
const BUFFER_MS: i64 = 200;

pub struct AudioOut {
    pacer: Pacer,
    client: IAudioClient,
    render: IAudioRenderClient,
    volume: ISimpleAudioVolume,
    buffer_frames: u32,
    channels: usize,
    /// The session volume and mute from before `muted`, put back on drop (Windows remembers them per app).
    restore: Option<(f32, bool)>,
}

/// The session volume (0..1) the next `AudioOut::new` sets when it is not muted (`play --volume`); 1.0 leaves the session alone.
/// shortcut: process-wide, one player per process, move it into the constructor when a second player is needed.
static SESSION_VOLUME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3F80_0000); // 1.0f32

/// The channel count (2, 6 or 8) the next player's audio thread opens (`play --audio`; `slot::play_session` sets it and puts stereo back once the player exists). Process-wide like the volume, for the same reason.
static CHANNELS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(2);

pub fn channels() -> usize {
    CHANNELS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_surround(s: crate::surround::Surround) {
    CHANNELS.store(s.channels(), std::sync::atomic::Ordering::Relaxed);
}

pub fn set_session_volume(v: f32) {
    debug_assert!((0.0..=1.0).contains(&v));
    SESSION_VOLUME.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

impl AudioOut {
    /// Opens the default render device. With `muted` the session volume is 0 and mute is on before the stream starts
    /// and before any sample is written; if that cannot be confirmed by reading it back, this fails.
    pub fn new(muted: bool) -> Result<AudioOut> {
        Self::with_channels(muted, 2)
    }

    /// `new` for 2, 6 or 8 channels (the layouts of `surround::Surround`).
    pub fn with_channels(muted: bool, channels: usize) -> Result<AudioOut> {
        if ![2, 6, 8].contains(&channels) {
            return Err(format!("{channels} output channels: only 2, 6 and 8 are made").into());
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| format!("no default audio output: {e}"))?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let wf = |tag: u32, n: usize, cb: u16| WAVEFORMATEX { wFormatTag: tag as u16, nChannels: n as u16, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 2 * n as u32, nBlockAlign: 2 * n as u16, wBitsPerSample: 16, cbSize: cb };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if channels == 2 {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_MS * 10_000, 0, &wf(WAVE_FORMAT_PCM, 2, 0), None)?;
            } else {
                let mask = crate::surround::Surround::from_channels(channels).mask();
                // PCM subtype GUID {00000001-0000-0010-8000-00AA00389B71}; 22 = bytes after the WAVEFORMATEX.
                let ext = WAVEFORMATEXTENSIBLE { Format: wf(0xFFFE, channels, 22), Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 16 }, dwChannelMask: mask, SubFormat: windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71) };
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_MS * 10_000, 0, std::ptr::addr_of!(ext).cast(), None)?;
            }
            let volume: ISimpleAudioVolume = client.GetService()?;
            let level = f32::from_bits(SESSION_VOLUME.load(std::sync::atomic::Ordering::Relaxed));
            let restore = if muted || level < 1.0 { Some((volume.GetMasterVolume()?, volume.GetMute()?.as_bool())) } else { None };
            // Built before the volume changes, so a failure below still puts the volume back on drop.
            let out = AudioOut { pacer: Pacer::default(), render: client.GetService()?, buffer_frames: client.GetBufferSize()?, channels, volume, client, restore };
            if muted {
                out.volume.SetMasterVolume(0.0, std::ptr::null())?;
                out.volume.SetMute(true, std::ptr::null())?;
                if out.volume()? != (0.0, true) {
                    return Err("could not set the audio session volume to 0".into());
                }
            }
            if !muted && level < 1.0 {
                out.volume.SetMasterVolume(level, std::ptr::null())?;
                out.volume.SetMute(false, std::ptr::null())?;
            }
            out.client.Start()?;
            Ok(out)
        }
    }

    /// The channel count opened.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The session volume and mute as the audio engine has them.
    pub fn volume(&self) -> Result<(f32, bool)> {
        unsafe { Ok((self.volume.GetMasterVolume()?, self.volume.GetMute()?.as_bool())) }
    }

    /// Frames queued in the device buffer, not yet played.
    pub fn queued(&self) -> Result<u32> {
        Ok(unsafe { self.client.GetCurrentPadding()? })
    }

    pub fn stats(&self) -> PaceStats {
        self.pacer.stats
    }

    /// Interleaved i16 at 48 kHz in the opened channel count, one packet. Never waits: the pacer decides from the queued amount whether the
    /// packet is played or dropped (latency matters more than completeness; dropping what is queued would need a
    /// stop and reset, an audible click), and an empty queue gets `TARGET_QUEUE_MS` of silence first. The device
    /// drains in real time, so the producer catches up by itself.
    pub fn write(&mut self, pcm: &[i16]) -> Result<()> {
        unsafe {
            let (padding, frames) = (self.client.GetCurrentPadding()?, pcm.len() as u32 / self.channels as u32);
            // Space first, so a packet skipped for lack of it is not counted as played. It never trips at the pacer's
            // high mark; it only keeps the write inside the buffer (an empty queue has the whole buffer free).
            if frames == 0 || frames > self.buffer_frames.saturating_sub(padding) {
                return Ok(());
            }
            let Some(prime_ms) = self.pacer.admit(padding * 1000 / RATE, frames * 1000 / RATE) else { return Ok(()) };
            let prime = prime_ms * RATE / 1000;
            if prime > 0 {
                self.render.GetBuffer(prime)?;
                self.render.ReleaseBuffer(prime, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            let dst = self.render.GetBuffer(frames)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), dst, frames as usize * 2 * self.channels);
            self.render.ReleaseBuffer(frames, 0)?;
            Ok(())
        }
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop(); // nothing is rendered after this, so the volume can go back
            if let Some((v, m)) = self.restore {
                let _ = self.volume.SetMasterVolume(v, std::ptr::null());
                let _ = self.volume.SetMute(m, std::ptr::null());
            }
        }
    }
}
