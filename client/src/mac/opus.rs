//! Opus decode with an AudioToolbox AudioConverter: 48 kHz stereo packets of 5 ms in, interleaved i16 out (converted here from the float the decoder makes).
use super::sys::*;
use crate::Result;
use std::ffi::c_void;

/// One 5 ms packet: frames per channel at 48 kHz.
const FRAMES: u32 = 240;
/// The longest Opus packet (120 ms): room for whatever one packet decodes to.
const MAX_FRAMES: u32 = 5760;
/// Returned by the input proc when the one packet has been given: not an error, but non-zero, so the converter does not treat it as the end of the stream.
const NO_MORE_INPUT: OSStatus = 1;

pub struct OpusDecoder {
    conv: AudioConverterRef,
}

struct Input {
    data: *mut c_void,
    len: u32,
    given: bool,
    desc: AudioStreamPacketDescription,
}

extern "C" fn feed(_conv: AudioConverterRef, packets: *mut u32, data: *mut AudioBufferList, desc: *mut *mut AudioStreamPacketDescription, user: *mut c_void) -> OSStatus {
    // SAFETY: `user` is the `Input` on `decode`'s stack, which lives until FillComplexBuffer returns.
    unsafe {
        let input = &mut *(user as *mut Input);
        if input.given {
            *packets = 0;
            return NO_MORE_INPUT;
        }
        input.given = true;
        input.desc = AudioStreamPacketDescription { mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: input.len };
        (*data).mNumberBuffers = 1;
        (*data).mBuffers[0] = AudioBuffer { mNumberChannels: 2, mDataByteSize: input.len, mData: input.data };
        if !desc.is_null() {
            *desc = &mut input.desc;
        }
        *packets = 1;
    }
    0
}

impl OpusDecoder {
    pub fn new() -> Result<OpusDecoder> {
        let source = AudioStreamBasicDescription { mSampleRate: 48_000.0, mFormatID: kAudioFormatOpus, mFramesPerPacket: FRAMES, mChannelsPerFrame: 2, ..Default::default() };
        let float = AudioStreamBasicDescription { mSampleRate: 48_000.0, mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked, mBytesPerPacket: 8, mFramesPerPacket: 1, mBytesPerFrame: 8, mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0 };
        let mut conv = std::ptr::null_mut();
        let status = unsafe { AudioConverterNew(&source, &float, &mut conv) };
        if status != 0 {
            return Err(format!("no Opus decoder in AudioToolbox: OSStatus {status}").into());
        }
        // The identification header as the decoder's cookie; whether it wants one for raw packets is not known, so a refusal is not an error.
        let head = crate::ogg::opus_head();
        unsafe { AudioConverterSetProperty(conv, kAudioConverterDecompressionMagicCookie, head.len() as u32, head.as_ptr().cast()) };
        Ok(OpusDecoder { conv })
    }

    /// Decodes one packet to interleaved stereo i16 (240 frames per 5 ms packet). An empty packet (a gap) gives 5 ms of silence.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        if packet.is_empty() {
            return Ok(vec![0; FRAMES as usize * 2]);
        }
        let mut pcm = vec![0f32; MAX_FRAMES as usize * 2];
        let mut out = AudioBufferList { mNumberBuffers: 1, mBuffers: [AudioBuffer { mNumberChannels: 2, mDataByteSize: (pcm.len() * 4) as u32, mData: pcm.as_mut_ptr().cast() }] };
        let mut input = Input { data: packet.as_ptr() as *mut c_void, len: packet.len() as u32, given: false, desc: AudioStreamPacketDescription::default() };
        let mut frames = MAX_FRAMES;
        let status = unsafe { AudioConverterFillComplexBuffer(self.conv, feed, (&mut input as *mut Input).cast(), &mut frames, &mut out, std::ptr::null_mut()) };
        if status != 0 && status != NO_MORE_INPUT {
            return Err(format!("Opus decode failed: OSStatus {status}").into());
        }
        Ok(pcm[..frames as usize * 2].iter().map(|f| (f.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect())
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe { AudioConverterDispose(self.conv) };
    }
}
