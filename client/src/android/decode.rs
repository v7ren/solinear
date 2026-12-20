//! Video decode with the NDK's AMediaCodec, straight to the Surface's window: every output buffer is released with render=true as it comes.
use crate::androidnal;
use crate::video::Codec;
use crate::Result;
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;
use std::time::Duration;

const FLAG_KEY_FRAME: u32 = 1;
const FLAG_CODEC_CONFIG: u32 = 2;
/// How long to wait for a free input buffer: the codec frees one within a frame time when it keeps up.
const INPUT_WAIT: Duration = Duration::from_millis(3);

pub struct Decoder {
    codec: MediaCodec,
    hevc: bool,
    /// The parameter sets last queued as codec config; an identical set is not sent again.
    params: Vec<u8>,
    pts_us: u64,
    pub presented: u64,
}

impl Decoder {
    pub fn new(codec: Codec, window: &NativeWindow, size: (u32, u32), fps: u32, full_range: bool) -> Result<Decoder> {
        let hevc = codec == Codec::Hevc;
        let mime = if hevc { "video/hevc" } else { "video/avc" };
        let c = MediaCodec::from_decoder_type(mime).ok_or_else(|| format!("this phone has no {mime} decoder"))?;
        let mut f = MediaFormat::new();
        f.set_str("mime", mime);
        f.set_i32("width", size.0 as i32);
        f.set_i32("height", size.1 as i32);
        f.set_i32("max-input-size", 4 << 20);
        f.set_i32("low-latency", 1);
        f.set_i32("priority", 0); // real time
        f.set_i32("operating-rate", fps as i32);
        f.set_i32("color-range", crate::androidopts::media_color_range(full_range));
        f.set_i32("vendor.qti-ext-dec-low-latency.enable", 1);
        c.configure(&f, Some(window), MediaCodecDirection::Decoder).map_err(|e| format!("configuring the decoder: {e}"))?;
        c.start().map_err(|e| format!("starting the decoder: {e}"))?;
        Ok(Decoder { codec: c, hevc, params: Vec::new(), pts_us: 0, presented: 0 })
    }

    /// Queues `data` in one input buffer; Ok(false) when the codec has no free buffer in time. A unit that does not fit is an error, with the buffer handed back empty.
    fn queue(&mut self, data: &[u8], flags: u32) -> Result<bool> {
        let DequeuedInputBufferResult::Buffer(mut b) = self.codec.dequeue_input_buffer(INPUT_WAIT)? else { return Ok(false) };
        let room = b.buffer_mut();
        if room.len() < data.len() {
            let n = room.len();
            self.codec.queue_input_buffer(b, 0, 0, 0, 0)?; // the buffer goes back, not leaked
            return Err(format!("a {} byte unit does not fit the decoder's {n} byte input buffer", data.len()).into());
        }
        for (d, s) in room.iter_mut().zip(data) {
            d.write(*s);
        }
        self.pts_us += 16_667;
        self.codec.queue_input_buffer(b, 0, data.len(), self.pts_us, flags)?;
        Ok(true)
    }

    /// One access unit (Annex B). On a key frame whose parameter sets differ from the last ones sent they go first, alone, as codec config; then the whole frame.
    /// Ok(false): no free input buffer, the frame was not queued (the caller asks for an IDR). Err: the codec or the unit is broken.
    pub fn push(&mut self, data: &[u8]) -> Result<bool> {
        let split = androidnal::split(data, self.hevc);
        if split.key && !split.params.is_empty() && split.params != self.params {
            if !self.queue(&split.params, FLAG_CODEC_CONFIG)? {
                return Ok(false);
            }
            self.params = split.params;
        }
        self.queue(data, if split.key { FLAG_KEY_FRAME } else { 0 })
    }

    /// Releases every finished picture to the screen, now.
    pub fn drain(&mut self) -> Result<()> {
        while let DequeuedOutputBufferInfoResult::Buffer(b) = self.codec.dequeue_output_buffer(Duration::ZERO)? {
            self.codec.release_output_buffer(b, true)?;
            self.presented += 1;
        }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.codec.stop();
    }
}
