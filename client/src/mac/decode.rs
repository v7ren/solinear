//! H.264 and HEVC decode with a VideoToolbox decompression session: hardware only, one synchronous call per frame, IOSurface backed 4:2:0 two plane pictures out.
//! What is decided (the sets, the length prefixes, when to rebuild) is `crate::annexb`; this file only calls the C API.
use super::sys::*;
use crate::annexb::{self, Sets, Step};
use crate::video::Codec;
use crate::Result;
use std::ffi::c_void;
use std::sync::Mutex;

/// One decoded frame: a retained CVPixelBuffer, which keeps VideoToolbox from reusing its IOSurface while it is shown.
pub struct Picture {
    buffer: CVImageBufferRef,
    pub width: u32,
    pub height: u32,
    /// 8 or 10 bits per sample (the buffer is '420v' or 'x420').
    pub bit_depth: u8,
}

impl Picture {
    pub fn surface(&self) -> IOSurfaceRef {
        unsafe { CVPixelBufferGetIOSurface(self.buffer) }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { CFRelease(self.buffer) };
    }
}

/// What the output callback leaves for `decode`; boxed, so its address (the callback's refcon) never changes.
#[derive(Default)]
struct Out {
    pictures: Mutex<Vec<usize>>,
    failed: Mutex<Option<OSStatus>>,
}

extern "C" fn output(refcon: *mut c_void, _frame: *mut c_void, status: OSStatus, _flags: u32, image: CVImageBufferRef, _pts: CMTime, _duration: CMTime) {
    // SAFETY: refcon is the `Out` of the decoder that made the session, which outlives the session.
    let out = unsafe { &*(refcon as *const Out) };
    if status != 0 {
        *out.failed.lock().unwrap() = Some(status);
    } else if !image.is_null() {
        unsafe { CFRetain(image) }; // the buffer is only borrowed for the call
        out.pictures.lock().unwrap().push(image as usize);
    }
}

pub struct Decoder {
    pub codec: Codec,
    ten_bit: bool,
    /// The pictures are full range (`playargs::pixel_format`); limited until `full_range` says otherwise.
    full_range: bool,
    session: VTDecompressionSessionRef,
    format: CMVideoFormatDescriptionRef,
    /// What the session was made from; None until the first parameter sets.
    sets: Option<Sets>,
    out: Box<Out>,
    frame: i64,
    /// The system took the session away since the last `take_lost`.
    lost: bool,
    /// Always true outside the smoke test (see `without_hardware`).
    require_hardware: bool,
}

fn check(what: &str, status: OSStatus) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed: OSStatus {status}").into())
    }
}

impl Decoder {
    /// Fails when this Mac has no hardware decoder for `codec`. With `ten_bit` the pictures are asked for as 'x420' (HEVC Main10).
    pub fn new(codec: Codec, ten_bit: bool) -> Result<Decoder> {
        if !supported(codec) {
            return Err(format!("no hardware {} decoder on this Mac", if codec == Codec::Hevc { "HEVC" } else { "H.264" }).into());
        }
        Ok(Decoder { codec, ten_bit, full_range: false, session: std::ptr::null_mut(), format: std::ptr::null(), sets: None, out: Box::default(), frame: 0, lost: false, require_hardware: true })
    }

    /// Asks for full range pictures (the ANNOUNCE asked the host for a full range stream), else limited.
    pub fn full_range(mut self, on: bool) -> Decoder {
        self.full_range = on;
        self
    }

    /// For the smoke test on a CI virtual machine only: no hardware decoder is required of the session.
    #[doc(hidden)]
    pub fn without_hardware(codec: Codec) -> Decoder {
        Decoder { codec, ten_bit: false, full_range: false, session: std::ptr::null_mut(), format: std::ptr::null(), sets: None, out: Box::default(), frame: 0, lost: false, require_hardware: false }
    }

    /// Feeds one Annex B access unit; returns the pictures that came out (usually one per call, none before the first parameter sets).
    pub fn decode(&mut self, annexb: &[u8]) -> Result<Vec<Picture>> {
        let split = annexb::split(self.codec, annexb);
        match annexb::plan(self.codec, self.sets.as_ref(), &split) {
            Step::NeedSets | Step::Empty => return Ok(Vec::new()),
            Step::Rebuild(sets) => {
                self.build(&sets)?;
                self.sets = Some(sets);
                if split.sample.is_empty() {
                    return Ok(Vec::new());
                }
            }
            Step::Submit => {}
        }
        unsafe { self.submit(&split.sample) }
    }

    unsafe fn submit(&mut self, sample: &[u8]) -> Result<Vec<Picture>> {
        let mut block = std::ptr::null();
        check("CMBlockBufferCreateWithMemoryBlock", CMBlockBufferCreateWithMemoryBlock(std::ptr::null(), std::ptr::null_mut(), sample.len(), std::ptr::null(), std::ptr::null(), 0, sample.len(), kCMBlockBufferAssureMemoryNowFlag, &mut block))?;
        let mut buffer = std::ptr::null();
        let made = check("CMBlockBufferReplaceDataBytes", CMBlockBufferReplaceDataBytes(sample.as_ptr().cast(), block, 0, sample.len())).and_then(|()| {
            let time = |value| CMTime { value, timescale: 60, flags: kCMTimeFlags_Valid, epoch: 0 };
            let timing = CMSampleTimingInfo { duration: time(1), presentationTimeStamp: time(self.frame), decodeTimeStamp: CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 } };
            self.frame += 1;
            check("CMSampleBufferCreateReady", CMSampleBufferCreateReady(std::ptr::null(), block, self.format, 1, 1, &timing, 1, &sample.len(), &mut buffer))
        });
        CFRelease(block);
        made?;
        let mut info = 0;
        // Flags 0: synchronous, the callback has run when this returns.
        let status = VTDecompressionSessionDecodeFrame(self.session, buffer, 0, std::ptr::null_mut(), &mut info);
        CFRelease(buffer);
        if status == kVTInvalidSessionErr {
            self.reset();
            self.lost = true; // the system took the session away (sleep, GPU change): the next parameter sets make a new one
            return Ok(Vec::new());
        }
        check("VTDecompressionSessionDecodeFrame", status)?;
        if self.out.pictures.lock().unwrap().is_empty() {
            VTDecompressionSessionFinishDelayedFrames(self.session); // a decoder that holds a picture back for reordering gives it now
        }
        VTDecompressionSessionWaitForAsynchronousFrames(self.session);
        if let Some(s) = self.out.failed.lock().unwrap().take() {
            return Err(format!("the decoder reported OSStatus {s}").into());
        }
        let bit_depth = if self.ten_bit { 10 } else { 8 };
        let got = std::mem::take(&mut *self.out.pictures.lock().unwrap());
        Ok(got.into_iter().map(|b| Picture { buffer: b as CVImageBufferRef, width: CVPixelBufferGetWidth(b as CVImageBufferRef) as u32, height: CVPixelBufferGetHeight(b as CVImageBufferRef) as u32, bit_depth }).collect())
    }

    /// True once after the session was lost: the caller asks the host for an IDR frame (the parameter sets come with it).
    pub fn take_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost)
    }

    fn reset(&mut self) {
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            if !self.format.is_null() {
                CFRelease(self.format);
            }
        }
        (self.session, self.format, self.sets) = (std::ptr::null_mut(), std::ptr::null(), None);
    }

    fn build(&mut self, sets: &Sets) -> Result<()> {
        self.reset();
        unsafe {
            let all: Vec<&[u8]> = sets.vps.iter().map(Vec::as_slice).chain([sets.sps.as_slice(), sets.pps.as_slice()]).collect();
            let (pointers, sizes): (Vec<*const u8>, Vec<usize>) = all.iter().map(|s| (s.as_ptr(), s.len())).unzip();
            let status = if self.codec == Codec::Hevc {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(std::ptr::null(), all.len(), pointers.as_ptr(), sizes.as_ptr(), 4, std::ptr::null(), &mut self.format)
            } else {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(std::ptr::null(), all.len(), pointers.as_ptr(), sizes.as_ptr(), 4, &mut self.format)
            };
            check("creating the format description from the parameter sets", status)?;

            let keys_cb = std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks).cast();
            let values_cb = std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks).cast();
            let dict = |pairs: &[(CFTypeRef, CFTypeRef)]| {
                let (k, v): (Vec<CFTypeRef>, Vec<CFTypeRef>) = pairs.iter().copied().unzip();
                CFDictionaryCreate(std::ptr::null(), k.as_ptr(), v.as_ptr(), pairs.len() as isize, keys_cb, values_cb)
            };
            let spec = dict(&if self.require_hardware { vec![(kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, kCFBooleanTrue)] } else { Vec::new() });
            let format = crate::playargs::pixel_format(self.ten_bit, self.full_range);
            let number = CFNumberCreate(std::ptr::null(), kCFNumberSInt32Type, std::ptr::addr_of!(format).cast());
            let iosurface = dict(&[]); // an empty dictionary asks for IOSurface backed buffers
            let attributes = dict(&[(kCVPixelBufferPixelFormatTypeKey, number), (kCVPixelBufferIOSurfacePropertiesKey, iosurface)]);
            let record = VTDecompressionOutputCallbackRecord { decompressionOutputCallback: output, decompressionOutputRefCon: &*self.out as *const Out as *mut c_void };
            let status = VTDecompressionSessionCreate(std::ptr::null(), self.format, spec, attributes, &record, &mut self.session);
            for o in [spec, number, iosurface, attributes] {
                CFRelease(o);
            }
            check("VTDecompressionSessionCreate (hardware decode required)", status)?;
            VTSessionSetProperty(self.session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue); // a hint: its failure changes nothing
        }
        Ok(())
    }
}

/// Whether VideoToolbox has a hardware decoder for `codec` on this Mac.
pub fn supported(codec: Codec) -> bool {
    unsafe { VTIsHardwareDecodeSupported(if codec == Codec::Hevc { kCMVideoCodecType_HEVC } else { kCMVideoCodecType_H264 }) != 0 }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.reset();
        for b in self.out.pictures.lock().unwrap().drain(..) {
            unsafe { CFRelease(b as CFTypeRef) };
        }
    }
}
