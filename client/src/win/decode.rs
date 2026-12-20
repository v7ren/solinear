//! H.264, HEVC and AV1 decode with the Media Foundation decoder MFT on a D3D11 device (DXVA hardware decode, NV12 textures out).
use crate::video::Codec;
use crate::Result;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

/// What the decoder reports about the stream's colour (from the bitstream's VUI), as Media Foundation's numbers
/// (MFVideoPrimaries, MFVideoTransferFunction, MFVideoTransferMatrix, MFNominalRange); 0 is "not stated".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Colour {
    pub primaries: u32,
    pub transfer: u32,
    pub matrix: u32,
    pub range: u32,
}

/// One decoded frame: a slice of the decoder's NV12 (8-bit) or P010 (10-bit) texture array. `width` x `height` is the visible size; the
/// texture itself can be larger (rounded up to the codec block size).
pub struct Picture {
    pub texture: ID3D11Texture2D,
    pub index: u32,
    pub width: u32,
    pub height: u32,
    /// 8 (NV12) or 10 (P010: 16-bit samples, the 10 bits in the high end).
    pub bit_depth: u8,
    pub colour: Colour,
    _sample: IMFSample, // keeps the decoder's buffer from being reused while we look at it
}

pub struct Decoder {
    pub device: ID3D11Device,
    pub codec: Codec,
    mft: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    /// Asked for HEVC Main10: P010 output is taken when the decoder offers it. Off: NV12 only, as always.
    ten_bit: bool,
    bit_depth: u8,
    colour: Colour,
    time: i64,
    _mf: super::MfStarted, // last field: MFShutdown runs after the MFT and the manager are released
}

/// The visible size of an output type: its display aperture, else the frame size. The decoder pads the frame
/// height up to a multiple of 16 (180 comes out as 192), and the aperture is what says so.
fn visible_size(t: &IMFMediaType) -> Result<(u32, u32)> {
    unsafe {
        let mut area = MFVideoArea::default();
        let buf = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, std::mem::size_of::<MFVideoArea>());
        if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, buf, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
            return Ok((area.Area.cx as u32, area.Area.cy as u32));
        }
        let v = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
        Ok(((v >> 32) as u32, v as u32))
    }
}

/// The decoder MFT for `codec`. H.264 is built in; the HEVC and AV1 ones come from the store's "HEVC Video Extensions" and
/// "AV1 Video Extension" packages, which are not registered by class id for desktop programs, so they are found by enumeration.
unsafe fn create_mft(codec: Codec, subtype: windows::core::GUID) -> Result<IMFTransform> {
    match codec {
        Codec::H264 => Ok(CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?),
        Codec::Hevc => enumerated_decoder(subtype, "HEVC"),
        Codec::Av1 => enumerated_decoder(subtype, "AV1").map_err(|e| format!("{e}: install the AV1 Video Extension (Microsoft Store) and try again").into()),
    }
}

/// The first enumerated synchronous decoder for `subtype` that is D3D11 aware (the sort puts hardware-backed ones first).
unsafe fn enumerated_decoder(subtype: windows::core::GUID, name: &str) -> Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
    let (mut found, mut n) = (std::ptr::null_mut(), 0);
    MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), None, &mut found, &mut n)?;
    if found.is_null() || n == 0 {
        return Err(format!("no {name} decoder is installed").into());
    }
    let all = std::slice::from_raw_parts_mut(found, n as usize);
    let aware = |t: &IMFTransform| t.GetAttributes().is_ok_and(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 1);
    let made = all.iter().flatten().filter_map(|a| a.ActivateObject::<IMFTransform>().ok()).find(aware);
    all.iter_mut().for_each(|a| drop(a.take()));
    CoTaskMemFree(Some(found as *const _));
    made.ok_or_else(|| format!("no D3D11 aware {name} decoder is installed").into())
}

impl Decoder {
    /// Fails with the reason when there is no D3D11 hardware device, or the decoder cannot use it.
    pub fn new(codec: Codec, width: u32, height: u32) -> Result<Decoder> {
        Self::new_with(codec, width, height, false)
    }

    /// `new`; with `ten_bit` an HEVC Main10 decoder that outputs P010 (an error for H.264, which is 8-bit here).
    pub fn new_with(codec: Codec, width: u32, height: u32, ten_bit: bool) -> Result<Decoder> {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)
                .map_err(|e| format!("no D3D11 hardware device: {e}"))?;
            Self::on_device_with(device.ok_or("no D3D11 device")?, codec, width, height, ten_bit)
        }
    }

    /// A decoder for `codec` on an existing device (the window's), for when the host does not offer the codec we hoped for.
    pub fn on_device(device: ID3D11Device, codec: Codec, width: u32, height: u32) -> Result<Decoder> {
        Self::on_device_with(device, codec, width, height, false)
    }

    pub fn on_device_with(device: ID3D11Device, codec: Codec, width: u32, height: u32, ten_bit: bool) -> Result<Decoder> {
        if ten_bit && codec != Codec::Hevc {
            return Err(crate::session::TEN_BIT_NEEDS_HEVC.into());
        }
        if ten_bit {
            let ok = device.cast::<ID3D11VideoDevice>().and_then(|vd| unsafe { vd.CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, DXGI_FORMAT_P010) });
            if !ok.as_ref().is_ok_and(|b| b.as_bool()) {
                return Err(format!("10-bit: this PC cannot decode HEVC Main10{}", ok.err().map(|e| format!(" ({e})")).unwrap_or_default()).into());
            }
        }
        if codec == Codec::Av1 {
            let ok = device.cast::<ID3D11VideoDevice>().and_then(|vd| unsafe { vd.CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, DXGI_FORMAT_NV12) });
            if !ok.as_ref().is_ok_and(|b| b.as_bool()) {
                return Err(format!("this PC's GPU cannot decode AV1{}", ok.err().map(|e| format!(" ({e})")).unwrap_or_default()).into());
            }
        }
        unsafe {
            let mf = super::mf_start()?; // pairs MFStartup on every path below, errors included
            let name = match codec { Codec::H264 => "H.264", Codec::Hevc => "HEVC", Codec::Av1 => "AV1" };
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or("no DXGI device manager")?;
            manager.ResetDevice(&device, token)?;

            let subtype = match codec { Codec::H264 => MFVideoFormat_H264, Codec::Hevc => MFVideoFormat_HEVC, Codec::Av1 => MFVideoFormat_AV1 };
            let mft = create_mft(codec, subtype).map_err(|e| format!("no {name} decoder MFT: {e}"))?;
            let attrs = mft.GetAttributes()?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(format!("the {name} decoder is not D3D11 aware: no hardware decode").into());
            }
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).map_err(|e| format!("the {name} decoder refused the D3D11 device: {e}"))?;
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, u64::from(width) << 32 | u64::from(height))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            if ten_bit {
                input.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_10.0 as u32)?;
            }
            mft.SetInputType(0, &input, 0).map_err(|e| format!("the {name} decoder refused the input type{}: {e}", if ten_bit { " (HEVC Main10)" } else { "" }))?;
            let mut d = Decoder { device, codec, mft, _manager: manager, width, height, ten_bit, bit_depth: 8, colour: Colour::default(), time: 0, _mf: mf };
            d.set_output_type()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    fn set_output_type(&mut self) -> Result<()> {
        unsafe {
            // 8-bit: NV12 only (as it always was). 10-bit: P010 first, and NV12 if the host sent 8-bit anyway (the picture says which).
            let wanted: &[(windows::core::GUID, u8)] = if self.ten_bit { &[(MFVideoFormat_P010, 10), (MFVideoFormat_NV12, 8)] } else { &[(MFVideoFormat_NV12, 8)] };
            for &(subtype, depth) in wanted {
                for i in 0.. {
                    let Ok(t) = self.mft.GetOutputAvailableType(0, i) else { break };
                    if t.GetGUID(&MF_MT_SUBTYPE)? == subtype {
                        self.mft.SetOutputType(0, &t, 0)?;
                        (self.width, self.height) = visible_size(&t)?;
                        self.bit_depth = depth;
                        let attr = |k| t.GetUINT32(k).unwrap_or(0);
                        self.colour = Colour { primaries: attr(&MF_MT_VIDEO_PRIMARIES), transfer: attr(&MF_MT_TRANSFER_FUNCTION), matrix: attr(&MF_MT_YUV_MATRIX), range: attr(&MF_MT_VIDEO_NOMINAL_RANGE) };
                        return Ok(());
                    }
                }
            }
            Err(format!("the decoder offers no {} output", if self.ten_bit { "P010 or NV12" } else { "NV12" }).into())
        }
    }

    /// Feeds one access unit (Annex B; for AV1 one temporal unit of OBUs); returns the pictures that came out (usually one per call).
    pub fn decode(&mut self, annexb: &[u8]) -> Result<Vec<Picture>> {
        unsafe {
            let buf = MFCreateMemoryBuffer(annexb.len() as u32)?;
            let (mut p, mut max) = (std::ptr::null_mut(), 0);
            buf.Lock(&mut p, Some(&mut max), None)?;
            std::ptr::copy_nonoverlapping(annexb.as_ptr(), p, annexb.len());
            buf.Unlock()?;
            buf.SetCurrentLength(annexb.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(self.time)?;
            sample.SetSampleDuration(166_666)?;
            self.time += 166_666;
            self.mft.ProcessInput(0, &sample, 0)?;

            let mut out = Vec::new();
            loop {
                let mut data = [MFT_OUTPUT_DATA_BUFFER::default()];
                let mut status = 0;
                match self.mft.ProcessOutput(0, &mut data, &mut status) {
                    Ok(()) => {
                        let sample = std::mem::ManuallyDrop::take(&mut data[0].pSample).ok_or("the decoder gave no sample")?;
                        std::mem::ManuallyDrop::drop(&mut data[0].pEvents);
                        out.push(self.picture(sample)?);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(out),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output_type()?,
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }

    fn picture(&self, sample: IMFSample) -> Result<Picture> {
        unsafe {
            let dxgi: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast().map_err(|_| "the decoder gave a system memory sample, not a D3D11 texture")?;
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let texture = ID3D11Texture2D::from_raw(raw);
            Ok(Picture { texture, index: dxgi.GetSubresourceIndex()?, width: self.width, height: self.height, bit_depth: self.bit_depth, colour: self.colour, _sample: sample })
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_subtype_nobody_decodes_is_an_error_not_a_crash() {
        let _mf = super::super::mf_start().unwrap();
        let e = unsafe { super::enumerated_decoder(windows::core::GUID::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0), "HEVC") };
        assert!(e.err().unwrap().to_string().contains("no HEVC decoder"));
    }
}
