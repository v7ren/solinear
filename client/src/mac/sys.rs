//! Our own declarations of the C functions and constants used from CoreFoundation, CoreMedia, CoreVideo, VideoToolbox, AudioToolbox and CoreGraphics.
//! Written from Apple's headers by hand and never linked or run: see NOTES "macOS backend".
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]
use std::ffi::c_void;

pub type OSStatus = i32;
pub type CFTypeRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CMVideoFormatDescriptionRef = *const c_void;
pub type CMBlockBufferRef = *const c_void;
pub type CMSampleBufferRef = *const c_void;
pub type CVImageBufferRef = *const c_void;
pub type IOSurfaceRef = *const c_void;
pub type VTDecompressionSessionRef = *mut c_void;
pub type AudioConverterRef = *mut c_void;
pub type AudioQueueRef = *mut c_void;

pub const kCFNumberSInt32Type: isize = 3;
pub const kCMBlockBufferAssureMemoryNowFlag: u32 = 1;
pub const kCMTimeFlags_Valid: u32 = 1;
/// 'avc1' and 'hvc1' (CMVideoCodecType)
pub const kCMVideoCodecType_H264: u32 = 0x6176_6331;
pub const kCMVideoCodecType_HEVC: u32 = 0x6876_6331;
/// kVTInvalidSessionErr
pub const kVTInvalidSessionErr: OSStatus = -12903;
/// 'opus', 'lpcm', 'dmgc'
pub const kAudioFormatOpus: u32 = 0x6F70_7573;
pub const kAudioFormatLinearPCM: u32 = 0x6C70_636D;
pub const kAudioConverterDecompressionMagicCookie: u32 = 0x646D_6763;
pub const kAudioFormatFlagIsFloat: u32 = 1;
pub const kAudioFormatFlagIsSignedInteger: u32 = 4;
pub const kAudioFormatFlagIsPacked: u32 = 8;
pub const kAudioQueueParam_Volume: u32 = 1;

/// CMTime is declared `#pragma pack(push, 4)`.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct CMSampleTimingInfo {
    pub duration: CMTime,
    pub presentationTimeStamp: CMTime,
    pub decodeTimeStamp: CMTime,
}

pub type VTDecompressionOutputCallback = extern "C" fn(refcon: *mut c_void, source_frame_refcon: *mut c_void, status: OSStatus, info_flags: u32, image_buffer: CVImageBufferRef, pts: CMTime, duration: CMTime);

#[repr(C)]
pub struct VTDecompressionOutputCallbackRecord {
    pub decompressionOutputCallback: VTDecompressionOutputCallback,
    pub decompressionOutputRefCon: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AudioStreamBasicDescription {
    pub mSampleRate: f64,
    pub mFormatID: u32,
    pub mFormatFlags: u32,
    pub mBytesPerPacket: u32,
    pub mFramesPerPacket: u32,
    pub mBytesPerFrame: u32,
    pub mChannelsPerFrame: u32,
    pub mBitsPerChannel: u32,
    pub mReserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioBuffer {
    pub mNumberChannels: u32,
    pub mDataByteSize: u32,
    pub mData: *mut c_void,
}

#[repr(C)]
pub struct AudioBufferList {
    pub mNumberBuffers: u32,
    pub mBuffers: [AudioBuffer; 1],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AudioStreamPacketDescription {
    pub mStartOffset: i64,
    pub mVariableFramesInPacket: u32,
    pub mDataByteSize: u32,
}

#[repr(C)]
pub struct AudioQueueBuffer {
    pub mAudioDataBytesCapacity: u32,
    pub mAudioData: *mut c_void,
    pub mAudioDataByteSize: u32,
    pub mUserData: *mut c_void,
    pub mPacketDescriptionCapacity: u32,
    pub mPacketDescriptions: *mut AudioStreamPacketDescription,
    pub mPacketDescriptionCount: u32,
}

pub type AudioConverterComplexInputDataProc = extern "C" fn(conv: AudioConverterRef, io_packets: *mut u32, io_data: *mut AudioBufferList, out_desc: *mut *mut AudioStreamPacketDescription, user: *mut c_void) -> OSStatus;
pub type AudioQueueOutputCallback = extern "C" fn(user: *mut c_void, queue: AudioQueueRef, buffer: *mut AudioQueueBuffer);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFAllocatorNull: CFAllocatorRef;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFTypeDictionaryKeyCallBacks: [u8; 0];
    pub static kCFTypeDictionaryValueCallBacks: [u8; 0];
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFNumberCreate(allocator: CFAllocatorRef, the_type: isize, value: *const c_void) -> CFTypeRef;
    pub fn CFDictionaryCreate(allocator: CFAllocatorRef, keys: *const CFTypeRef, values: *const CFTypeRef, n: isize, key_callbacks: *const c_void, value_callbacks: *const c_void) -> CFDictionaryRef;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    pub fn CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator: CFAllocatorRef, count: usize, pointers: *const *const u8, sizes: *const usize, nal_header_length: i32, out: *mut CMVideoFormatDescriptionRef) -> OSStatus;
    pub fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator: CFAllocatorRef, count: usize, pointers: *const *const u8, sizes: *const usize, nal_header_length: i32, extensions: CFDictionaryRef, out: *mut CMVideoFormatDescriptionRef) -> OSStatus;
    pub fn CMBlockBufferCreateWithMemoryBlock(structure_allocator: CFAllocatorRef, memory_block: *mut c_void, block_length: usize, block_allocator: CFAllocatorRef, custom_block_source: *const c_void, offset_to_data: usize, data_length: usize, flags: u32, out: *mut CMBlockBufferRef) -> OSStatus;
    pub fn CMBlockBufferReplaceDataBytes(source: *const c_void, destination: CMBlockBufferRef, offset: usize, length: usize) -> OSStatus;
    pub fn CMSampleBufferCreateReady(allocator: CFAllocatorRef, data_buffer: CMBlockBufferRef, format: CMVideoFormatDescriptionRef, num_samples: isize, num_timing: isize, timing: *const CMSampleTimingInfo, num_sizes: isize, sizes: *const usize, out: *mut CMSampleBufferRef) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;
    pub fn CVPixelBufferGetIOSurface(buffer: CVImageBufferRef) -> IOSurfaceRef;
    pub fn CVPixelBufferGetWidth(buffer: CVImageBufferRef) -> usize;
    pub fn CVPixelBufferGetHeight(buffer: CVImageBufferRef) -> usize;
    pub fn CVPixelBufferGetPixelFormatType(buffer: CVImageBufferRef) -> u32;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    pub static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    pub static kVTDecompressionPropertyKey_RealTime: CFStringRef;
    pub fn VTIsHardwareDecodeSupported(codec_type: u32) -> u8;
    pub fn VTDecompressionSessionCreate(allocator: CFAllocatorRef, format: CMVideoFormatDescriptionRef, decoder_specification: CFDictionaryRef, image_buffer_attributes: CFDictionaryRef, callback: *const VTDecompressionOutputCallbackRecord, out: *mut VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionDecodeFrame(session: VTDecompressionSessionRef, sample: CMSampleBufferRef, flags: u32, source_frame_refcon: *mut c_void, info_flags_out: *mut u32) -> OSStatus;
    pub fn VTDecompressionSessionFinishDelayedFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    pub fn VTSessionSetProperty(session: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> OSStatus;
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    pub fn AudioConverterNew(source: *const AudioStreamBasicDescription, destination: *const AudioStreamBasicDescription, out: *mut AudioConverterRef) -> OSStatus;
    pub fn AudioConverterSetProperty(conv: AudioConverterRef, property: u32, size: u32, data: *const c_void) -> OSStatus;
    pub fn AudioConverterFillComplexBuffer(conv: AudioConverterRef, input_proc: AudioConverterComplexInputDataProc, user: *mut c_void, io_output_packets: *mut u32, out_data: *mut AudioBufferList, out_desc: *mut AudioStreamPacketDescription) -> OSStatus;
    pub fn AudioConverterDispose(conv: AudioConverterRef) -> OSStatus;
    pub fn AudioQueueNewOutput(format: *const AudioStreamBasicDescription, callback: AudioQueueOutputCallback, user: *mut c_void, run_loop: *const c_void, run_loop_mode: CFStringRef, flags: u32, out: *mut AudioQueueRef) -> OSStatus;
    pub fn AudioQueueAllocateBuffer(queue: AudioQueueRef, bytes: u32, out: *mut *mut AudioQueueBuffer) -> OSStatus;
    pub fn AudioQueueEnqueueBuffer(queue: AudioQueueRef, buffer: *mut AudioQueueBuffer, num_descs: u32, descs: *const AudioStreamPacketDescription) -> OSStatus;
    pub fn AudioQueueStart(queue: AudioQueueRef, start_time: *const c_void) -> OSStatus;
    pub fn AudioQueueStop(queue: AudioQueueRef, immediate: u8) -> OSStatus;
    pub fn AudioQueueDispose(queue: AudioQueueRef, immediate: u8) -> OSStatus;
    pub fn AudioQueueSetParameter(queue: AudioQueueRef, parameter: u32, value: f32) -> OSStatus;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    /// `connected` is a boolean_t (int).
    pub fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
}

// Linked so that the class lookups by name find the framework's classes.
#[link(name = "GameController", kind = "framework")]
extern "C" {}
