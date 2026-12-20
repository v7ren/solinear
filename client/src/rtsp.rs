//! RTSP handshake, SPEC.md "RTSP session negotiation" (plain rtsp:// only).
use crate::session::StreamConfig;
use crate::video::Codec;
use crate::Result;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// One request per TCP connection; the answer runs to the close.
pub trait RtspLink {
    fn roundtrip(&mut self, request: &[u8]) -> Result<Vec<u8>>;
}

pub struct Tcp {
    authority: String,
}

impl Tcp {
    pub fn new(url: &str) -> Result<Tcp> {
        Ok(Tcp { authority: authority(url)?.into() })
    }
}

impl RtspLink for Tcp {
    fn roundtrip(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        let addr = self.authority.to_socket_addrs()?.next().ok_or("RTSP host did not resolve")?;
        // The host is not listening for an instant after launch returns: retry a refused connect.
        let t0 = Instant::now();
        let mut s = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused && t0.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(500))
                }
                r => break r?,
            }
        };
        s.set_read_timeout(Some(Duration::from_secs(15)))?;
        s.write_all(request)?;
        let mut out = Vec::new();
        s.take(1 << 20).read_to_end(&mut out)?;
        Ok(out)
    }
}

/// "host:port" of an rtsp:// URL.
pub fn authority(url: &str) -> Result<&str> {
    if url.starts_with("rtspenc://") {
        // shortcut: encrypted RTSP is not implemented; launch sends no corever, so the host never asks for it
        return Err("encrypted RTSP is not supported".into());
    }
    let rest = url.strip_prefix("rtsp://").ok_or("not an rtsp:// URL")?;
    Ok(rest.split('/').next().unwrap_or(rest))
}

/// What the rest of the session needs from the handshake.
#[derive(Debug, PartialEq)]
pub struct Negotiated {
    pub audio_port: u16,
    pub video_port: u16,
    pub control_port: u16,
    /// The 16 ASCII characters the first bytes of each UDP ping carry.
    pub audio_ping: [u8; 16],
    pub video_ping: [u8; 16],
    pub control_connect_data: u32,
    pub host_features: u32,
    /// What the host can do / demands / what we turned on: bit 1 control, 2 video, 4 audio.
    pub encryption_supported: u32,
    pub encryption_requested: u32,
    pub encryption_enabled: u32,
    pub ref_invalidation: bool,
    /// Reference frame invalidation is on for this stream: the host offers it and `StreamConfig::rfi` allows it. The host's reference buffer size (SPEC video 10: 5 when 0 is announced): a range this long or longer cannot be invalidated. Never for AV1. None: IDR requests only.
    pub rfi: Option<u32>,
    pub hevc: bool,
    pub av1: bool,
    /// What the ANNOUNCE asked for.
    pub codec: Codec,
    /// The Opus multistream layout of the audio packets (SPEC audio 4), from the DESCRIBE lines.
    pub layout: crate::surround::Layout,
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    pub fn parse(raw: &[u8]) -> Result<Response> {
        let text = std::str::from_utf8(raw).map_err(|_| "RTSP response is not text")?;
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
        let mut lines = head.split("\r\n");
        let start = lines.next().unwrap_or("");
        let mut w = start.split_whitespace();
        if w.next() != Some("RTSP/1.0") {
            return Err(format!("not an RTSP response: {start:?}").into());
        }
        let status = w.next().and_then(|s| s.parse().ok()).ok_or("RTSP response has no status code")?;
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect();
        Ok(Response { status, headers, body: body.into() })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// The value of "a=<name>:" in a DESCRIBE body, as a number; None when absent.
fn attr(body: &str, name: &str) -> Option<u32> {
    let i = body.find(&format!("a={name}:"))? + 3 + name.len();
    let digits: String = body[i..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

pub fn request(method: &str, target: &str, cseq: u32, authority: &str, session: Option<&str>, extra: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut m = format!("{method} {target} RTSP/1.0\r\nCSeq: {cseq}\r\nX-GS-ClientVersion: 14\r\nHost: {authority}\r\n");
    if let Some(s) = session {
        m += &format!("Session: {s}\r\n");
    }
    for (k, v) in extra {
        m += &format!("{k}: {v}\r\n");
    }
    if !body.is_empty() {
        m += &format!("Content-type: application/sdp\r\nContent-length: {}\r\n", body.len()); // lowercase l: the host insists
    }
    (m + "\r\n" + body).into_bytes()
}

/// Audio frame duration we ask for, ms.
pub const PACKET_DURATION_MS: u32 = 5;

/// The negotiated video packet size; video encryption shrinks it by the 32-byte header.
pub fn packet_size(configured: usize, enc_enabled: u32) -> usize {
    configured - if enc_enabled & 2 != 0 { 32 } else { 0 }
}

/// HEVC when the client allows it and the host's DESCRIBE offers it (SPEC rtsp 5), else H.264. AV1 only through `StreamConfig::av1`, never by itself.
pub fn choose_codec(client_hevc: bool, host_hevc: bool) -> Codec {
    if client_hevc && host_hevc {
        Codec::Hevc
    } else {
        Codec::H264
    }
}

/// The encoderCscMode value (SPEC rtsp 7): colour space in bits 1 and up, full range in bit 0. The 10-bit announce stays BT.2020 limited (4): its picture path takes the range from the decoder.
pub fn csc_mode(cfg: &StreamConfig) -> u32 {
    if cfg.ten_bit { 4 } else { 2 | u32::from(cfg.full_range) }
}

/// The host's reference buffer when 0 is announced for H.264 and HEVC (SPEC video 10, nvenc_base set_ref_frames).
const HOST_REFS: u32 = 5;

/// ANNOUNCE body. SDR 8-bit 4:2:0; video stays unencrypted unless the host demands it.
/// `rfi`: ask for 0 reference frames (the host's own buffer, which invalidation needs), else 1.
pub fn sdp(cfg: &StreamConfig, codec: Codec, video_port: u16, enc_enabled: u32, rfi: bool) -> String {
    // 80% of the configured rate, as the reference client does; the host prefers the configured figure below anyway.
    let max_kbps = (cfg.bitrate_kbps / 10 * 8).min(100_000);
    let attrs: Vec<(&str, String)> = vec![
        ("x-nv-video[0].clientViewportWd", cfg.width.to_string()),
        ("x-nv-video[0].clientViewportHt", cfg.height.to_string()),
        ("x-nv-video[0].maxFPS", cfg.fps.to_string()),
        ("x-nv-video[0].packetSize", packet_size(cfg.packet_size, enc_enabled).to_string()),
        ("x-nv-video[0].videoEncoderSlicesPerFrame", "1".into()),
        ("x-nv-video[0].maxNumReferenceFrames", if rfi { "0" } else { "1" }.into()),
        // 8-bit: BT.709 (1 << 1), bit 0 full range, and dynamic range 0. 10-bit (SPEC rtsp): BT.2020 limited (2 << 1 = 4) and dynamic range 1.
        ("x-nv-video[0].encoderCscMode", csc_mode(cfg).to_string()),
        ("x-nv-video[0].dynamicRangeMode", if cfg.ten_bit { "1" } else { "0" }.into()),
        ("x-nv-vqos[0].bitStreamFormat", match codec { Codec::H264 => 0, Codec::Hevc => 1, Codec::Av1 => 2 }.to_string()),
        ("x-nv-clientSupportHevc", u8::from(codec == Codec::Hevc).to_string()),
        ("x-nv-vqos[0].bw.maximumBitrateKbps", max_kbps.to_string()),
        ("x-ml-video.configuredBitrateKbps", cfg.bitrate_kbps.to_string()),
        ("x-nv-vqos[0].fec.minRequiredFecPackets", "2".into()),
        ("x-nv-vqos[0].fec.enable", "1".into()),
        ("x-nv-vqos[0].bllFec.enable", "0".into()),
        ("x-nv-vqos[0].qosTrafficType", "5".into()),
        ("x-nv-aqos.qosTrafficType", "4".into()),
        ("x-nv-general.featureFlags", (0x87 | if enc_enabled & 4 != 0 { 0x20 } else { 0 }).to_string()),
        ("x-nv-general.useReliableUdp", "13".into()),
        ("x-ml-general.featureFlags", "3".into()),
        ("x-ss-general.encryptionEnabled", enc_enabled.to_string()),
        ("x-ss-video[0].chromaSamplingType", "0".into()),
        ("x-nv-audio.surround.numChannels", cfg.surround.channels().to_string()),
        ("x-nv-audio.surround.channelMask", cfg.surround.mask().to_string()),
        ("x-nv-audio.surround.enable", u8::from(cfg.surround.channels() > 2).to_string()),
        ("x-nv-audio.surround.AudioQuality", "0".into()), // always normal quality: high quality is never asked for
        ("x-nv-aqos.packetDuration", PACKET_DURATION_MS.to_string()),
    ];
    let mut s = String::from("v=0\r\no=solclient 0 14 IN IPv4 0.0.0.0\r\ns=solclient\r\n");
    for (k, v) in attrs {
        s += &format!("a={k}:{v} \r\n");
    }
    s + &format!("t=0 0\r\nm=video {video_port}  \r\n")
}

fn server_port(r: &Response) -> Result<u16> {
    let t = r.header("Transport").ok_or("SETUP reply has no Transport header")?;
    let p = t.split_once("server_port=").ok_or("Transport has no server_port")?.1;
    let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<u16>()? {
        0 => Err("server_port 0".into()),
        n => Ok(n),
    }
}

fn ping(r: &Response) -> [u8; 16] {
    // A payload that is not exactly 16 characters counts as zero.
    r.header("X-SS-Ping-Payload").and_then(|p| p.as_bytes().try_into().ok()).unwrap_or([0; 16])
}

/// OPTIONS, DESCRIBE, SETUP x3, ANNOUNCE, PLAY.
pub fn handshake(link: &mut dyn RtspLink, url: &str, cfg: &StreamConfig) -> Result<Negotiated> {
    let auth = authority(url)?;
    let mut cseq = 0;
    let mut send = |link: &mut dyn RtspLink, method: &str, target: &str, session: Option<&str>, extra: &[(&str, &str)], body: &str| {
        cseq += 1;
        let r = Response::parse(&link.roundtrip(&request(method, target, cseq, auth, session, extra, body))?)?;
        if r.status != 200 {
            return Err(format!("RTSP {method} answered {}", r.status).into());
        }
        Ok::<_, crate::Error>(r)
    };
    const IMS: (&str, &str) = ("If-Modified-Since", "Thu, 01 Jan 1970 00:00:00 GMT");
    const TRANSPORT: (&str, &str) = ("Transport", "unicast;X-GS-ClientPort=50000-50001");

    send(link, "OPTIONS", url, None, &[], "")?;
    let d = send(link, "DESCRIBE", url, None, &[("Accept", "application/sdp"), IMS], "")?.body;
    if cfg.av1 && !d.contains("AV1/90000") {
        return Err("--codec av1: the host does not offer AV1".into());
    }
    let supported = attr(&d, "x-ss-general.encryptionSupported").unwrap_or(0);
    let requested = attr(&d, "x-ss-general.encryptionRequested").unwrap_or(0);
    // Control always; video only when the host demands it, audio also when the caller wants it.
    let enabled = (supported & 1) | (supported & (requested | if cfg.audio_encryption { 4 } else { 0 }) & 6);

    let audio = send(link, "SETUP", "streamid=audio/0/0", None, &[TRANSPORT, IMS], "")?;
    let session = audio.header("Session").ok_or("audio SETUP reply has no Session header")?;
    let session = session.split(';').next().unwrap_or(session).to_string();
    let video = send(link, "SETUP", "streamid=video/0/0", Some(&session), &[TRANSPORT, IMS], "")?;
    let control = send(link, "SETUP", "streamid=control/13/0", Some(&session), &[TRANSPORT, IMS], "")?;
    let (hevc, av1) = (d.contains("sprop-parameter-sets=AAAAAU"), d.contains("AV1/90000"));
    let codec = if cfg.av1 { Codec::Av1 } else { choose_codec(cfg.hevc, hevc) };
    if cfg.ten_bit && codec != Codec::Hevc {
        return Err(if cfg.hevc { "10-bit video needs HEVC and the host does not offer it".into() } else { crate::session::TEN_BIT_NEEDS_HEVC.into() });
    }
    let ref_invalidation = d.contains("x-nv-video[0].refPicInvalidation");
    let n = Negotiated {
        audio_port: server_port(&audio)?,
        video_port: server_port(&video)?,
        control_port: server_port(&control)?,
        audio_ping: ping(&audio),
        video_ping: ping(&video),
        control_connect_data: control.header("X-SS-Connect-Data").and_then(|v| v.parse().ok()).unwrap_or(0),
        host_features: attr(&d, "x-ss-general.featureFlags").unwrap_or(0),
        encryption_supported: supported,
        encryption_requested: requested,
        encryption_enabled: enabled,
        ref_invalidation,
        // Never AV1 for now: what an AV1 decoder's reference slots hold after discarded frames is unverified (the host would keep 8 buffers).
        rfi: (cfg.rfi && ref_invalidation && codec != Codec::Av1).then_some(HOST_REFS),
        hevc,
        av1,
        codec,
        layout: crate::surround::Layout::from_describe(&d, cfg.surround)?,
    };
    send(link, "ANNOUNCE", "streamid=control/13/0", Some(&session), &[], &sdp(cfg, codec, n.video_port, enabled, n.rfi.is_some()))?;
    send(link, "PLAY", "/", Some(&session), &[], "")?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surround::Surround;

    fn cfg() -> StreamConfig {
        StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: false, hevc: false, packet_size: crate::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false }
    }

    #[test]
    fn parses_ok_and_error_responses() {
        let r = Response::parse(b"RTSP/1.0 200 OK\r\nCSeq: 3\r\nsession: DEADBEEFCAFE;timeout = 90\r\nTransport: server_port=63998\r\n\r\n").unwrap();
        assert_eq!((r.status, r.header("Session")), (200, Some("DEADBEEFCAFE;timeout = 90")));
        assert_eq!(server_port(&r).unwrap(), 63998);
        let r = Response::parse(b"RTSP/1.0 404 NOT FOUND\r\nCSeq: 1\r\n\r\n").unwrap();
        assert_eq!(r.status, 404);
        assert!(Response::parse(b"HTTP/1.1 200 OK\r\n\r\n").is_err());
        assert!(Response::parse(b"").is_err());
    }

    #[test]
    fn describe_attributes_are_read_by_name() {
        let d = "a=x-ss-general.featureFlags:3\na=x-ss-general.encryptionSupported:5\n";
        assert_eq!(attr(d, "x-ss-general.featureFlags"), Some(3));
        assert_eq!(attr(d, "x-ss-general.encryptionSupported"), Some(5));
        assert_eq!(attr(d, "x-ss-general.encryptionRequested"), None);
    }

    #[test]
    fn the_configured_bitrate_reaches_the_announce_with_the_same_adjustment_and_the_default_is_unchanged() {
        let s = sdp(&StreamConfig { bitrate_kbps: 4_000, ..cfg() }, Codec::H264, 63998, 1, false);
        assert!(s.contains("x-ml-video.configuredBitrateKbps:4000 ") && s.contains("x-nv-vqos[0].bw.maximumBitrateKbps:3200 "), "{s}");
        let big = sdp(&StreamConfig { bitrate_kbps: 150_000, ..cfg() }, Codec::H264, 63998, 1, false);
        assert!(big.contains("configuredBitrateKbps:150000 ") && big.contains("maximumBitrateKbps:100000 "), "the cap on the maximum stays");
        let d = sdp(&cfg(), Codec::H264, 63998, 1, false);
        assert!(d.contains("configuredBitrateKbps:10000 ") && d.contains("maximumBitrateKbps:8000 "));
    }

    #[test]
    fn the_configured_packet_size_reaches_the_announce_and_the_default_is_unchanged() {
        let small = StreamConfig { packet_size: 1184, ..cfg() };
        assert!(sdp(&small, Codec::H264, 63998, 1, false).contains("x-nv-video[0].packetSize:1184 "));
        assert!(sdp(&small, Codec::H264, 63998, 3, false).contains("x-nv-video[0].packetSize:1152 "), "video encryption still takes 32 off");
        assert_eq!(cfg().packet_size, 1392);
        assert_eq!(sdp(&cfg(), Codec::H264, 63998, 1, false), sdp(&StreamConfig { packet_size: 1392, ..cfg() }, Codec::H264, 63998, 1, false));
        assert!(sdp(&cfg(), Codec::H264, 63998, 1, false).contains("x-nv-video[0].packetSize:1392 "));
    }

    #[test]
    fn announce_carries_the_required_attributes_and_fits_the_host_buffer() {
        let s = sdp(&cfg(), Codec::H264, 63998, 1, false);
        for a in [
            "x-nv-video[0].clientViewportWd:1280 ",
            "x-nv-video[0].clientViewportHt:720 ",
            "x-nv-video[0].maxFPS:60 ",
            "x-nv-video[0].packetSize:1392 ",
            "x-nv-video[0].videoEncoderSlicesPerFrame:1 ",
            "x-nv-video[0].maxNumReferenceFrames:1 ",
            "x-nv-vqos[0].bw.maximumBitrateKbps:8000 ",
            "x-ml-video.configuredBitrateKbps:10000 ",
            "x-nv-general.useReliableUdp:13 ",
            "x-ss-general.encryptionEnabled:1 ",
            "x-nv-audio.surround.numChannels:2 ",
            "x-nv-audio.surround.channelMask:3 ",
            "x-nv-audio.surround.AudioQuality:0 ",
            "x-nv-vqos[0].bitStreamFormat:0 ",
            "x-nv-clientSupportHevc:0 ",
        ] {
            assert!(s.contains(&format!("a={a}\r\n")), "missing {a}");
        }
        let req = request("ANNOUNCE", "streamid=control/13/0", 6, "127.0.0.1:64010", Some("DEADBEEFCAFE"), &[], &s);
        assert!(req.len() < 2048, "{} bytes", req.len());
        assert!(String::from_utf8(req).unwrap().contains(&format!("Content-length: {}\r\n", s.len())));
        // Video encryption shrinks the packet by the 32-byte header.
        assert!(sdp(&cfg(), Codec::H264, 1, 3, false).contains("packetSize:1360 "));
    }

    #[test]
    fn the_announce_carries_the_surround_layout_and_always_normal_quality() {
        for (s, n, mask, enable) in [(Surround::Stereo, 2, 3, 0), (Surround::S51, 6, 63, 1), (Surround::S71, 8, 1599, 1)] {
            let d = sdp(&StreamConfig { surround: s, ..cfg() }, Codec::H264, 63998, 1, false);
            for a in [format!("x-nv-audio.surround.numChannels:{n}"), format!("x-nv-audio.surround.channelMask:{mask}"), format!("x-nv-audio.surround.enable:{enable}"), "x-nv-audio.surround.AudioQuality:0".into(), "x-nv-aqos.packetDuration:5".into()] {
                assert!(d.contains(&format!("a={a} \r\n")), "{s:?} {a}");
            }
        }
    }

    #[test]
    fn the_colour_mode_is_bt709_with_the_range_in_bit_0_and_the_reference_frames_follow_rfi() {
        let full = StreamConfig { full_range: true, ..cfg() };
        assert_eq!((csc_mode(&cfg()), csc_mode(&full)), (2, 3), "BT.709 limited, BT.709 full");
        assert_eq!(csc_mode(&StreamConfig { ten_bit: true, ..full }), 4, "10-bit stays BT.2020 limited");
        assert!(sdp(&full, Codec::H264, 63998, 1, false).contains("a=x-nv-video[0].encoderCscMode:3 \r\n"));
        assert!(sdp(&full, Codec::H264, 63998, 1, false).contains("a=x-nv-video[0].maxNumReferenceFrames:1 \r\n"));
        assert!(sdp(&full, Codec::H264, 63998, 1, true).contains("a=x-nv-video[0].maxNumReferenceFrames:0 \r\n"));
    }

    #[test]
    fn hevc_is_asked_for_only_when_the_client_allows_it_and_the_host_offers_it() {
        assert_eq!(choose_codec(true, true), Codec::Hevc);
        assert_eq!([choose_codec(true, false), choose_codec(false, true), choose_codec(false, false)], [Codec::H264; 3]);
        let s = sdp(&cfg(), Codec::Hevc, 63998, 1, false);
        assert!(s.contains("a=x-nv-vqos[0].bitStreamFormat:1 \r\n") && s.contains("a=x-nv-clientSupportHevc:1 \r\n"));
    }
}
