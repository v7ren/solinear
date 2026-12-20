//! Opus to sound: AMediaCodec "audio/opus" decodes the 5 ms packets to 16-bit PCM, AAudio plays them. Only built when the Sound switch is on:
//! with it off, `AudioOut::new` is never called, so no codec and no audio stream exist.
use crate::androidopts::opus_csd;
use crate::Result;
use ndk::audio::{AudioFormat, AudioPerformanceMode, AudioSharingMode, AudioStream, AudioStreamBuilder};
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection};
use ndk::media::media_format::MediaFormat;
use std::time::Duration;

pub struct AudioOut {
    dec: MediaCodec,
    out: AudioStream,
    pub played: u64,
    pub dropped: u64,
}

impl AudioOut {
    pub fn new() -> Result<AudioOut> {
        let dec = MediaCodec::from_decoder_type("audio/opus").ok_or("this phone has no Opus decoder")?;
        let mut f = MediaFormat::new();
        f.set_str("mime", "audio/opus");
        f.set_i32("sample-rate", 48_000);
        f.set_i32("channel-count", 2);
        for (i, csd) in opus_csd().iter().enumerate() {
            f.set_buffer(&format!("csd-{i}"), csd);
        }
        dec.configure(&f, None, MediaCodecDirection::Decoder).map_err(|e| format!("configuring the Opus decoder: {e}"))?;
        dec.start().map_err(|e| format!("starting the Opus decoder: {e}"))?;
        let out = AudioStreamBuilder::new()?
            .format(AudioFormat::PCM_I16)
            .channel_count(2)
            .sample_rate(48_000)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .sharing_mode(AudioSharingMode::Shared)
            .open_stream()
            .map_err(|e| format!("opening the audio output: {e}"))?;
        out.request_start().map_err(|e| format!("starting the audio output: {e}"))?;
        Ok(AudioOut { dec, out, played: 0, dropped: 0 })
    }

    /// One Opus packet in; whatever PCM is ready goes to the speaker. Never waits: a full speaker buffer drops the samples (counted).
    pub fn push(&mut self, opus: &[u8]) -> Result<()> {
        if let DequeuedInputBufferResult::Buffer(mut b) = self.dec.dequeue_input_buffer(Duration::from_millis(3))? {
            let room = b.buffer_mut();
            if room.len() >= opus.len() {
                for (d, s) in room.iter_mut().zip(opus) {
                    d.write(*s);
                }
                self.dec.queue_input_buffer(b, 0, opus.len(), 0, 0)?;
            } else {
                self.dec.queue_input_buffer(b, 0, 0, 0, 0)?; // the buffer goes back, not leaked
                return Err(format!("a {} byte Opus packet does not fit the decoder's input buffer", opus.len()).into());
            }
        }
        while let DequeuedOutputBufferInfoResult::Buffer(b) = self.dec.dequeue_output_buffer(Duration::ZERO)? {
            let pcm = &b.buffer()[b.info().offset() as usize..][..b.info().size() as usize];
            let frames = (pcm.len() / 4) as i32; // 2 channels of 2 bytes
            // SAFETY: `pcm` holds `frames` whole stereo frames of i16.
            match unsafe { self.out.write(pcm.as_ptr().cast(), frames, 0) } {
                Ok(n) if n as i32 == frames => self.played += 1,
                _ => self.dropped += 1,
            }
            self.dec.release_output_buffer(b, false)?;
        }
        Ok(())
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        let _ = self.out.request_stop();
        let _ = self.dec.stop();
    }
}
