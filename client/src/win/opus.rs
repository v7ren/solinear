//! Opus decode with the Media Foundation Opus decoder MFT (Windows 10+): 48 kHz mono or stereo, 16-bit interleaved out. `Multi` runs one
//! decoder per stream of a surround packet.
use crate::surround::Layout;
use crate::Result;
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

/// One 5 ms packet: frames per channel at 48 kHz.
const FRAMES: usize = 240;

pub struct OpusDecoder {
    channels: usize,
    mft: IMFTransform,
    float: bool,
    _mf: super::MfStarted, // last field: MFShutdown runs after the MFT is released
}

impl OpusDecoder {
    /// Fails with the reason when the machine has no Opus decoder MFT or it refuses the stream type.
    pub fn new() -> Result<OpusDecoder> {
        Self::with_channels(2)
    }

    /// One Opus stream of 1 or 2 channels.
    pub fn with_channels(channels: usize) -> Result<OpusDecoder> {
        assert!(channels == 1 || channels == 2);
        unsafe {
            let mf = super::mf_start()?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSOpusDecoder, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("no Opus decoder MFT: {e}"))?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Opus)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
            input.SetBlob(&MF_MT_USER_DATA, &crate::ogg::opus_head_for(channels as u8))?;
            mft.SetInputType(0, &input, 0).map_err(|e| format!("the Opus decoder refused the input type: {e}"))?;
            let (mut chosen, mut float) = (None, false);
            for i in 0.. {
                let Ok(t) = mft.GetOutputAvailableType(0, i) else { break };
                let sub: GUID = t.GetGUID(&MF_MT_SUBTYPE)?;
                if sub == MFAudioFormat_PCM && t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0) == 16 {
                    (chosen, float) = (Some(t), false);
                    break;
                }
                if sub == MFAudioFormat_Float && chosen.is_none() {
                    (chosen, float) = (Some(t), true);
                }
            }
            let out = chosen.ok_or("the Opus decoder offers no 16-bit or float PCM output")?;
            mft.SetOutputType(0, &out, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(OpusDecoder { channels, mft, float, _mf: mf })
        }
    }

    /// Decodes one packet to interleaved i16 (its 1 or 2 channels): 240 frames per 5 ms packet, give or take what the decoder holds
    /// back at the start. An empty packet (a gap) gives 5 ms of silence.
    // shortcut: the OS decoder exposes no loss concealment; libopus PLC later if gaps are audible.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        if packet.is_empty() {
            return Ok(vec![0; FRAMES * self.channels]);
        }
        unsafe {
            let buf = MFCreateMemoryBuffer(packet.len() as u32)?;
            let (mut p, mut max) = (std::ptr::null_mut(), 0);
            buf.Lock(&mut p, Some(&mut max), None)?;
            std::ptr::copy_nonoverlapping(packet.as_ptr(), p, packet.len());
            buf.Unlock()?;
            buf.SetCurrentLength(packet.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            self.mft.ProcessInput(0, &sample, 0)?;

            let info = self.mft.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let mut pcm = Vec::new();
            loop {
                let mut data = [MFT_OUTPUT_DATA_BUFFER::default()];
                if !provides {
                    let s = MFCreateSample()?;
                    // At least the longest Opus packet (120 ms) in stereo float, whatever the decoder asks for (mono needs half).
                    s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(5760 * 8))?)?;
                    data[0].pSample = std::mem::ManuallyDrop::new(Some(s));
                }
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut data, &mut status);
                let sample = std::mem::ManuallyDrop::take(&mut data[0].pSample);
                std::mem::ManuallyDrop::drop(&mut data[0].pEvents);
                match r {
                    Ok(()) => self.append(&sample.ok_or("the decoder gave no sample")?, &mut pcm)?,
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(pcm),
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }

    fn append(&self, sample: &IMFSample, pcm: &mut Vec<i16>) -> Result<()> {
        unsafe {
            let buf = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            buf.Lock(&mut p, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(p, len as usize);
            if self.float {
                pcm.extend(bytes.chunks_exact(4).map(|b| (f32::from_le_bytes(b.try_into().unwrap()).clamp(-1.0, 1.0) * 32767.0).round() as i16));
            } else {
                pcm.extend(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            }
            buf.Unlock()?;
            Ok(())
        }
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        }
    }
}

/// The decoders of one surround layout: a packet is split into its streams (`opusms`), each decoded on its own and the channels placed.
pub struct Multi {
    layout: Layout,
    streams: Vec<OpusDecoder>,
    /// Packets that did not split into the layout's streams: each played as a gap.
    malformed: u64,
}

impl Multi {
    pub fn new(layout: Layout) -> Result<Multi> {
        let streams = (0..layout.streams).map(|i| OpusDecoder::with_channels(layout.stream_channels(i))).collect::<Result<_>>()?;
        Ok(Multi { layout, streams, malformed: 0 })
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn malformed(&self) -> u64 {
        self.malformed
    }

    /// Interleaved i16 in the device's channel order. An empty packet (a gap) is silence in every stream, and so is one that does not split
    /// into the streams (counted in `malformed`); a decoder error is an Err.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        let gap = vec![Vec::new(); self.streams.len()];
        let parts = if packet.is_empty() {
            gap
        } else {
            crate::opusms::split(packet, self.streams.len()).unwrap_or_else(|_| {
                self.malformed += 1;
                gap
            })
        };
        let parts = self.streams.iter_mut().zip(&parts).map(|(d, p)| d.decode(p)).collect::<Result<Vec<_>>>()?;
        Ok(self.layout.mix(&parts)?)
    }
}
