//! AudioQueue output: 48 kHz stereo i16, pulled by the queue's callback from a `Ring` that `write` fills under the `Pacer`'s decisions (the same pacer as `win::audio_out`).
//! Muted means no queue at all: nothing is ever opened, so no sound is possible.
use super::sys::*;
use crate::audio::{PaceStats, Pacer};
use crate::audioring::{Ring, RATE};
use crate::Result;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

/// Four buffers of 10 ms: the queue's own latency (up to 40 ms) is about the pacer's target, and a callback has 10 ms to come in time.
const BUFFERS: usize = 4;
const BUFFER_FRAMES: u32 = 480;

pub struct AudioOut {
    pacer: Pacer,
    live: Option<Live>,
}

struct Live {
    queue: AudioQueueRef,
    ring: Arc<Mutex<Ring>>,
    /// The callback's user data: one strong count, given back on drop after the queue is gone.
    user: *const Mutex<Ring>,
}

extern "C" fn refill(user: *mut c_void, queue: AudioQueueRef, buffer: *mut AudioQueueBuffer) {
    // SAFETY: `user` is the `Mutex<Ring>` kept alive by `Live::user`; the buffer is one the queue allocated for us.
    unsafe {
        let ring = &*(user as *const Mutex<Ring>);
        let samples = std::slice::from_raw_parts_mut((*buffer).mAudioData.cast::<i16>(), BUFFER_FRAMES as usize * 2);
        ring.lock().unwrap().pull(samples);
        (*buffer).mAudioDataByteSize = BUFFER_FRAMES * 4;
        AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null());
    }
}

impl AudioOut {
    /// `volume` 0..1 (None: 1). With `muted` the output is not opened.
    pub fn new(muted: bool, volume: Option<f32>) -> Result<AudioOut> {
        if muted {
            return Ok(AudioOut { pacer: Pacer::default(), live: None });
        }
        let format = AudioStreamBasicDescription { mSampleRate: f64::from(RATE), mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked, mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2, mBitsPerChannel: 16, mReserved: 0 };
        let ring = Arc::new(Mutex::new(Ring::default()));
        let user = Arc::into_raw(ring.clone());
        let mut queue = std::ptr::null_mut();
        let mut live = Live { queue, ring, user };
        unsafe {
            let status = AudioQueueNewOutput(&format, refill, user as *mut c_void, std::ptr::null(), std::ptr::null(), 0, &mut queue);
            if status != 0 {
                drop(Arc::from_raw(user));
                return Err(format!("no audio output: AudioQueueNewOutput OSStatus {status}").into());
            }
            live.queue = queue;
            let out = AudioOut { pacer: Pacer::default(), live: Some(live) };
            // From here a failure drops `out`, which disposes the queue.
            AudioQueueSetParameter(queue, kAudioQueueParam_Volume, volume.unwrap_or(1.0));
            for _ in 0..BUFFERS {
                let mut buffer = std::ptr::null_mut();
                let status = AudioQueueAllocateBuffer(queue, BUFFER_FRAMES * 4, &mut buffer);
                if status != 0 {
                    return Err(format!("AudioQueueAllocateBuffer OSStatus {status}").into());
                }
                refill(user as *mut c_void, queue, buffer); // silence from the empty ring, enqueued
            }
            let status = AudioQueueStart(queue, std::ptr::null());
            if status != 0 {
                return Err(format!("AudioQueueStart OSStatus {status}").into());
            }
            Ok(out)
        }
    }

    pub fn stats(&self) -> PaceStats {
        self.pacer.stats
    }

    /// Interleaved stereo i16 at 48 kHz, one packet. Never waits: the pacer decides from the queued amount whether it is played or dropped.
    pub fn write(&mut self, pcm: &[i16]) {
        let Some(live) = &self.live else { return };
        let mut ring = live.ring.lock().unwrap();
        let ms = pcm.len() as u32 / 2 * 1000 / RATE;
        if let Some(prime) = self.pacer.admit(ring.queued_ms(), ms) {
            ring.push_silence(prime);
            ring.push(pcm);
        }
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        if let Some(live) = self.live.take() {
            unsafe {
                AudioQueueDispose(live.queue, 1); // immediate: no callback runs after this returns
                drop(Arc::from_raw(live.user));
            }
        }
    }
}
