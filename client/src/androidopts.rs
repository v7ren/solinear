//! The decisions of the Android app that are not Android calls: the host address, the options string from the Java side, the phone's motion
//! (which sensor the host asked for, how fast, and into the pad's axes), and the Opus set-up bytes. Plain, so the tests run on Windows.
use crate::gamepad::{self, ACCEL, GYRO};
use crate::Result;

/// `host`, `host:port`, `[v6]`, `[v6]:port` (a bare `::1` is a host too). The host comes back without brackets; the default port is 47989.
/// Same rule as the `parse_host` of main.rs, which is in the binary and cannot be shared.
pub fn parse_host(arg: &str) -> Result<(String, u16)> {
    let arg = arg.trim();
    let (host, port) = if let Some(rest) = arg.strip_prefix('[') {
        let (h, tail) = rest.split_once(']').ok_or("no closing ] in the host")?;
        match tail {
            "" => (h, 47989),
            t => (h, t.strip_prefix(':').ok_or("junk after the ] in the host")?.parse()?),
        }
    } else {
        match arg.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, p.parse()?),
            _ => (arg, 47989),
        }
    };
    if host.is_empty() || port == 0 {
        return Err(format!("{arg:?}: an empty host or port 0").into());
    }
    Ok((host.into(), port))
}

/// What the start screen asks for, as `key=value;key=value` (the Java side writes it). Unknown keys are an error: a typo must not pass.
#[derive(Debug, PartialEq, Clone)]
pub struct Options {
    pub send_input: bool,
    pub sound: bool,
    pub size: (u32, u32),
    pub fps: u32,
    /// kbit/s; None: the formula of `bitrate_kbps`.
    pub bitrate: Option<u32>,
    pub hevc: bool,
    /// Android Surface.ROTATION_* of the screen, 0 to 3, for the phone's sensors.
    pub rotation: u8,
    /// Full range colour (`range=full`, the default) or limited (`range=limited`): what the ANNOUNCE asks the host for and what the decoder is told the stream is.
    pub full_range: bool,
    /// `rfi=1` (off by default): ask the host to repair a loss from an older good picture instead of a full new one; not yet run against a host.
    pub rfi: bool,
}

impl Options {
    pub fn parse(s: &str) -> Result<Options> {
        let mut o = Options { send_input: false, sound: false, size: (1920, 1080), fps: 60, bitrate: None, hevc: false, rotation: 1, full_range: true, rfi: false };
        for kv in s.split(';').filter(|p| !p.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("option {kv:?} has no ="))?;
            let flag = || -> Result<bool> { Ok(v.parse::<u8>()? != 0) };
            match k {
                "input" => o.send_input = flag()?,
                "sound" => o.sound = flag()?,
                "hevc" => o.hevc = flag()?,
                "w" => o.size.0 = v.parse()?,
                "h" => o.size.1 = v.parse()?,
                "fps" => o.fps = v.parse()?,
                "bitrate" => o.bitrate = Some(v.parse::<u32>()?).filter(|&b| b != 0),
                "range" => o.full_range = match v { "full" => true, "limited" => false, _ => return Err(format!("range {v:?}: full or limited").into()) },
                "rfi" => o.rfi = flag()?,
                "rotation" => o.rotation = v.parse::<u8>()? % 4,
                _ => return Err(format!("unknown option {k:?}").into()),
            }
        }
        if o.size.0 == 0 || o.size.1 == 0 || o.fps == 0 {
            return Err("size and fps must not be 0".into());
        }
        if let Some(b) = o.bitrate {
            crate::session::check_bitrate(b)?;
        }
        Ok(o)
    }

    /// The same formula as the Windows slot: 10 Mbit/s at 1280x720x60, scaling with pixels per second.
    pub fn bitrate_kbps(&self) -> u32 {
        self.bitrate.unwrap_or((10_000.0 * (u64::from(self.size.0) * u64::from(self.size.1) * u64::from(self.fps)) as f64 / (1280.0 * 720.0 * 60.0)) as u32)
    }
}

/// MediaFormat.COLOR_RANGE_FULL (1) or COLOR_RANGE_LIMITED (2), the `color-range` key the decoder is configured with: what it assumes when the stream's own VUI says nothing
/// (the host's does say, from the same `encoderCscMode` bit).
pub fn media_color_range(full_range: bool) -> i32 {
    if full_range { 1 } else { 2 }
}

/// Which phone sensors the host asked for (SPEC control 0x5501, controller 0 only) and how often.
#[derive(Default)]
pub struct Motion {
    rate_hz: [u16; 2],
    last_ms: [Option<u64>; 2],
}

impl Motion {
    /// A motion-enable message from the host; other controllers and unknown sensor types are ignored. Rate 0 stops that sensor.
    pub fn enable(&mut self, controller: u16, rate_hz: u16, sensor: u8) {
        if controller == 0 && (sensor == ACCEL || sensor == GYRO) {
            self.rate_hz[usize::from(sensor - 1)] = rate_hz;
            self.last_ms[usize::from(sensor - 1)] = None;
        }
    }

    /// The packet for one sensor sample (`raw` in the phone's own axes, rad/s for the gyro), or None when the host did not ask for it or
    /// the last one went out less than 1/rate ago.
    pub fn sample(&mut self, sensor: u8, raw: [f32; 3], rotation: u8, now_ms: u64) -> Option<Vec<u8>> {
        let i = usize::from(sensor.checked_sub(1)?);
        let rate = *self.rate_hz.get(i)?;
        if rate == 0 || self.last_ms[i].is_some_and(|t| now_ms.saturating_sub(t) < 900 / u64::from(rate)) {
            return None;
        }
        self.last_ms[i] = Some(now_ms);
        let [x, y, z] = to_pad(raw, rotation);
        let k = if sensor == GYRO { 180.0 / std::f32::consts::PI } else { 1.0 };
        Some(gamepad::motion(0, sensor, x * k, y * k, z * k))
    }
}

/// Android sensor axes (x right, y toward the top edge, z out of the screen, in the phone's natural orientation) to the axes SDL gives a pad held in
/// front of the player (SPEC: flat and at rest the accelerometer reads (0, +g, 0)): the phone is held like a pad, screen toward the player, in
/// the screen orientation `rotation` (Surface.ROTATION_*). x is right, y is toward the sky, z is toward the player.
pub fn to_pad(v: [f32; 3], rotation: u8) -> [f32; 3] {
    let [x, y, z] = v;
    let (sx, sy) = match rotation % 4 {
        0 => (x, y),
        1 => (-y, x),
        2 => (-x, -y),
        _ => (y, -x),
    };
    [sx, z, -sy]
}

/// The three CSD buffers MediaCodec's Opus decoder wants: OpusHead, then the pre-skip and the seek pre-roll in nanoseconds (8 bytes, native order = little endian on Android).
pub fn opus_csd() -> [Vec<u8>; 3] {
    let pre_skip_ns: u64 = 120 * 1_000_000_000 / 48_000;
    [crate::ogg::opus_head(), pre_skip_ns.to_le_bytes().to_vec(), 80_000_000u64.to_le_bytes().to_vec()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_with_and_without_brackets_and_ports() {
        let p = |a| parse_host(a).unwrap();
        assert_eq!(p("pc"), ("pc".into(), 47989));
        assert_eq!(p(" 192.168.1.2:57989 "), ("192.168.1.2".into(), 57989));
        assert_eq!(p("[::1]:57989"), ("::1".into(), 57989));
        assert_eq!(p("::1"), ("::1".into(), 47989));
        assert!(parse_host("").is_err() && parse_host("h:0").is_err() && parse_host("[::1").is_err() && parse_host("[::1]x").is_err());
    }

    #[test]
    fn options_default_off_and_typos_are_refused() {
        let d = Options::parse("").unwrap();
        assert!(!d.send_input && !d.sound, "input and sound are off unless asked");
        assert_eq!(d.bitrate_kbps(), 22_500, "1080p60");
        let o = Options::parse("input=1;sound=1;w=1280;h=720;fps=30;hevc=1;rotation=3;bitrate=0").unwrap();
        assert!(o.send_input && o.sound && o.hevc);
        assert_eq!((o.size, o.fps, o.rotation, o.bitrate_kbps()), ((1280, 720), 30, 3, 5_000));
        assert_eq!(Options::parse("bitrate=8000").unwrap().bitrate_kbps(), 8_000);
        for bad in ["sound", "snd=1", "w=0", "bitrate=5", "input=x"] {
            assert!(Options::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_range_option_defaults_to_full_and_picks_the_media_codec_range() {
        assert!(Options::parse("").unwrap().full_range && Options::parse("range=full").unwrap().full_range && !Options::parse("range=limited").unwrap().full_range);
        assert!(Options::parse("range=tv").is_err());
        assert!(!Options::parse("").unwrap().rfi && Options::parse("rfi=1").unwrap().rfi);
        // MediaFormat.COLOR_RANGE_FULL = 1, COLOR_RANGE_LIMITED = 2
        assert_eq!((media_color_range(true), media_color_range(false)), (1, 2));
    }

    #[test]
    fn a_phone_flat_on_a_table_reads_like_a_pad_flat_on_a_table() {
        for r in 0..4 {
            assert_eq!(to_pad([0.0, 0.0, 9.81], r), [0.0, 9.81, 0.0], "rotation {r}");
        }
        // landscape (rotation 1): the phone's top edge points left; tipping its right edge (sensor +x) down reads as screen y
        assert_eq!(to_pad([1.0, 2.0, 3.0], 0), [1.0, 3.0, -2.0]);
        assert_eq!(to_pad([1.0, 2.0, 3.0], 1), [-2.0, 3.0, -1.0]);
    }

    #[test]
    fn motion_goes_out_only_when_the_host_asked_for_controller_0_and_at_its_rate() {
        let mut m = Motion::default();
        assert!(m.sample(GYRO, [0.0; 3], 0, 0).is_none(), "not asked");
        m.enable(1, 100, GYRO);
        assert!(m.sample(GYRO, [0.0; 3], 0, 0).is_none(), "controller 1 is not ours");
        m.enable(0, 100, GYRO);
        let p = m.sample(GYRO, [std::f32::consts::PI, 0.0, 0.0], 0, 1000).unwrap();
        assert_eq!(&p[8..10], &[0, GYRO]);
        assert_eq!(f32::from_le_bytes(p[12..16].try_into().unwrap()), 180.0, "rad/s to deg/s");
        assert!(m.sample(GYRO, [0.0; 3], 0, 1004).is_none(), "faster than 100 Hz");
        assert!(m.sample(GYRO, [0.0; 3], 0, 1010).is_some());
        assert!(m.sample(ACCEL, [0.0; 3], 0, 1010).is_none(), "the accelerometer was not asked for");
        m.enable(0, 0, GYRO);
        assert!(m.sample(GYRO, [0.0; 3], 0, 2000).is_none(), "stopped");
    }

    #[test]
    fn the_opus_setup_is_the_head_and_two_nanosecond_values() {
        let [head, skip, preroll] = opus_csd();
        assert_eq!(&head[..8], b"OpusHead");
        assert_eq!(u64::from_le_bytes(skip.try_into().unwrap()), 2_500_000);
        assert_eq!(u64::from_le_bytes(preroll.try_into().unwrap()), 80_000_000);
    }
}
