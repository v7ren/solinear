//! The options of `solclient play` on macOS: the ones that work, and a plain error for each Windows option that does not (yet). Pure.
use crate::{session, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Auto,
    H264,
    Hevc,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub muted: bool,
    pub volume: Option<f32>,
    pub seconds: Option<u64>,
    pub send_input: bool,
    pub gamepads: bool,
    pub fullscreen: bool,
    pub capture_mouse: bool,
    pub stats: bool,
    /// `--overlay`: the on-screen stats start on (Ctrl+Option+Shift+S toggles); `SOLCLIENT_OVERLAY=1` also starts it (read by the player, `overlay::env_on`).
    pub overlay: bool,
    /// `--monitor`: None = where the system puts the window.
    pub secondary: Option<bool>,
    pub codec: Choice,
    pub size: (u32, u32),
    pub fps: u32,
    pub packet_size: usize,
    pub bitrate_kbps: Option<u32>,
    /// `--range full|limited`: the colour range asked of the host, and the pixel format the pictures are decoded to (`pixel_format`). Full by default.
    pub full_range: bool,
    /// `--rfi` (off by default): ask the host to repair a loss from an older good picture instead of a full new one; not yet run against a host.
    pub rfi: bool,
    /// `--loss-log`: print every IDR or invalidation request with its reason (`stream::set_loss_log`).
    pub loss_log: bool,
    /// `--reconnect` (off by default, as on Windows; `--no-reconnect` turns it off again): when the network goes away the window stays with its last picture and the app is resumed (`reconnect`).
    pub reconnect: bool,
}

impl Default for Args {
    fn default() -> Args {
        Args { muted: false, volume: None, seconds: None, send_input: false, gamepads: true, fullscreen: false, capture_mouse: false, stats: false, overlay: false, secondary: None, codec: Choice::Auto, size: (1280, 720), fps: 60, packet_size: session::DEFAULT_PACKET_SIZE, bitrate_kbps: None, full_range: true, rfi: false, loss_log: false, reconnect: false }
    }
}

/// Windows options with the reason they do nothing here; each takes a value when the bool is true.
const UNSUPPORTED: &[(&str, bool, &str)] = &[
    ("--shot", true, "no screenshots yet"),
    ("--bench", false, "the benchmark is Windows only"),
    ("--desktop", true, "the benchmark is Windows only"),
    ("--csv", true, "the benchmark is Windows only"),
    ("--display-stats", false, "the benchmark is Windows only"),
    ("--no-tearing", false, "the layer presenter has no tearing mode"),
    ("--no-waitable", false, "the layer presenter has no waitable swap chain"),
    ("--system-keys", false, "no keyboard hook for system shortcuts on macOS yet"),
    ("--10bit", false, "10-bit and HDR need the Metal presenter, which is not built yet"),
];

fn wxh(v: &str) -> Result<(u32, u32)> {
    let (w, h) = v.split_once('x').ok_or_else(|| format!("--size {v}: expected WxH"))?;
    let (w, h): (u32, u32) = (w.parse().map_err(|e| format!("--size {v}: {e}"))?, h.parse().map_err(|e| format!("--size {v}: {e}"))?);
    if w == 0 || h == 0 {
        return Err(format!("--size {v}: zero").into());
    }
    Ok((w, h))
}

pub fn parse(opts: &[&str]) -> Result<Args> {
    let mut a = Args::default();
    let mut it = opts.iter();
    while let Some(&o) = it.next() {
        if let Some((_, _, why)) = UNSUPPORTED.iter().find(|u| u.0 == o) {
            return Err(format!("{o} is not supported on macOS yet: {why}").into());
        }
        match o {
            "--mute" => a.muted = true,
            "--send-input" => a.send_input = true,
            "--no-gamepad" => a.gamepads = false,
            "--no-rumble" => {} // rumble is not built on macOS: there is nothing to turn off
            "--fullscreen" => a.fullscreen = true,
            "--capture-mouse" => a.capture_mouse = true,
            "--stats" => a.stats = true,
            "--overlay" => a.overlay = true,
            "--vsync" => {} // the system already shows a window's pictures in step with the display: nothing to turn on
            "--rfi" => a.rfi = true,
            "--loss-log" => a.loss_log = true,
            "--reconnect" => a.reconnect = true,
            "--no-reconnect" => a.reconnect = false,
            _ => {
                let v = *it.next().ok_or_else(|| format!("{o}: needs a value"))?;
                match o {
                    "--monitor" => a.secondary = Some(match v { "secondary" => true, "primary" => false, _ => return Err(format!("--monitor {v}: primary or secondary").into()) }),
                    "--volume" => {
                        let x: f32 = v.parse().map_err(|e| format!("--volume {v}: {e}"))?;
                        if !(0.0..=1.0).contains(&x) {
                            return Err(format!("--volume {v}: must be between 0 and 1").into());
                        }
                        a.volume = Some(x);
                    }
                    "--seconds" => a.seconds = Some(v.parse().map_err(|e| format!("--seconds {v}: {e}"))?),
                    "--size" => a.size = wxh(v)?,
                    "--fps" => {
                        a.fps = v.parse().map_err(|e| format!("--fps {v}: {e}"))?;
                        if a.fps == 0 {
                            return Err("--fps 0".into());
                        }
                    }
                    "--packet-size" => {
                        a.packet_size = v.parse().map_err(|e| format!("--packet-size {v}: {e}"))?;
                        session::check_packet_size(a.packet_size)?;
                    }
                    "--bitrate" => {
                        let b = v.parse().map_err(|e| format!("--bitrate {v}: {e}"))?;
                        session::check_bitrate(b)?;
                        a.bitrate_kbps = Some(b);
                    }
                    "--range" => a.full_range = match v { "full" => true, "limited" => false, _ => return Err(format!("--range {v}: full or limited").into()) },
                    "--codec" => a.codec = match v { "auto" => Choice::Auto, "h264" => Choice::H264, "hevc" => Choice::Hevc, _ => return Err(format!("--codec {v}: auto, h264 or hevc").into()) },
                    _ => return Err(format!("unknown play option {o}").into()),
                }
            }
        }
    }
    Ok(a)
}

/// The window for a stream of `size` pixels, as (x, y, width, height) in points: its shape fitted inside `visible` (x, y, width, height of the screen's visible frame, less any title bar), never larger than that,
/// filling it at the stream's aspect (a small stream is scaled up; the stream's pixels are not the window's points), centred. Whole points.
pub fn fit_points(size: (u32, u32), visible: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let (vx, vy, vw, vh) = visible;
    let (pw, ph) = (f64::from(size.0), f64::from(size.1));
    let k = (vw / pw).min(vh / ph);
    let (w, h) = ((pw * k).round().clamp(1.0, vw.max(1.0)), (ph * k).round().clamp(1.0, vh.max(1.0)));
    (vx + ((vw - w) / 2.0).floor().max(0.0), vy + ((vh - h) / 2.0).floor().max(0.0), w, h)
}

/// The CVPixelFormatType the decoder is asked for, 4:2:0 two planes: '420v' / '420f' (8-bit video range / full range) and 'x420' / 'xf20' (10-bit). Core Animation reads the range of the
/// IOSurface it shows from this format, so it must match the `encoderCscMode` bit the ANNOUNCE sent. Here and not in `mac` so the test runs everywhere.
pub fn pixel_format(ten_bit: bool, full_range: bool) -> i32 {
    match (ten_bit, full_range) {
        (false, false) => 0x3432_3076,
        (false, true) => 0x3432_3066,
        (true, false) => 0x7834_3230,
        (true, true) => 0x7866_3230,
    }
}

/// The bitrate asked for: `--bitrate`, else 10 Mbit/s at 1280x720x60 scaled by pixels per second (the formula of `slot::bitrate_kbps`, which is Windows only).
pub fn bitrate(a: &Args) -> u32 {
    a.bitrate_kbps.unwrap_or_else(|| (10_000.0 * (u64::from(a.size.0) * u64::from(a.size.1) * u64::from(a.fps)) as f64 / (1280.0 * 720.0 * 60.0)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(o: &[&str]) -> String {
        parse(o).unwrap_err().to_string()
    }

    #[test]
    fn the_defaults_and_every_working_option() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        let a = parse(&["--mute", "--volume", "0.5", "--seconds", "9", "--send-input", "--no-gamepad", "--fullscreen", "--codec", "hevc", "--bitrate", "5000", "--stats", "--overlay", "--size", "1920x1080", "--fps", "30", "--monitor", "secondary", "--packet-size", "1024", "--capture-mouse", "--no-rumble"]).unwrap();
        assert_eq!((a.muted, a.volume, a.seconds, a.send_input, a.gamepads, a.fullscreen, a.codec, a.bitrate_kbps, a.stats), (true, Some(0.5), Some(9), true, false, true, Choice::Hevc, Some(5000), true));
        assert!(a.overlay && !parse(&["--stats"]).unwrap().overlay, "--overlay is its own switch");
        assert_eq!((a.size, a.fps, a.secondary, a.packet_size, a.capture_mouse), ((1920, 1080), 30, Some(true), 1024, true));
    }

    #[test]
    fn the_options_solinear_sends() {
        for codec in ["h264", "hevc"] {
            let a = parse(&["--size", "2560x1440", "--fps", "120", "--bitrate", "150000", "--packet-size", "1184", "--fullscreen", "--codec", codec, "--vsync", "--send-input", "--mute", "--volume", "0", "--monitor", "secondary", "--seconds", "12"]).unwrap();
            assert_eq!((a.size, a.fps, a.bitrate_kbps, a.packet_size, a.fullscreen, a.send_input, a.muted, a.volume, a.secondary, a.seconds), ((2560, 1440), 120, Some(150_000), 1184, true, true, true, Some(0.0), Some(true), Some(12)));
        }
        assert!(parse(&["--send-input", "--fullscreen"]).is_ok());
    }

    #[test]
    fn a_window_fits_the_visible_frame() {
        // 16:9 stream, 16:10 screen (1440x900 points; menu bar and dock leave 1440x800): the height limits, centred
        assert_eq!(fit_points((1920, 1080), (0.0, 0.0, 1440.0, 800.0)), (9.0, 0.0, 1422.0, 800.0));
        // a stream smaller than the screen is scaled up to fill it
        assert_eq!(fit_points((1280, 720), (0.0, 25.0, 2560.0, 1400.0)), (35.0, 25.0, 2489.0, 1400.0));
        // the width limits
        assert_eq!(fit_points((1920, 1080), (0.0, 0.0, 1440.0, 875.0)), (0.0, 32.0, 1440.0, 810.0));
        // a 16:10 stream in a wide, short area
        assert_eq!(fit_points((1920, 1200), (0.0, 0.0, 1000.0, 500.0)), (100.0, 0.0, 800.0, 500.0));
    }

    #[test]
    fn the_range_picks_the_pixel_format_and_defaults_to_full() {
        assert!(!Args::default().rfi && parse(&["--rfi", "--loss-log"]).map(|a| (a.rfi, a.loss_log)).unwrap() == (true, true));
        assert!(Args::default().full_range && parse(&["--range", "full"]).unwrap().full_range && !parse(&["--range", "limited"]).unwrap().full_range);
        assert!(err(&["--range", "tv"]).contains("full or limited"));
        let fourcc = |s: &[u8; 4]| i32::from_be_bytes(*s);
        assert_eq!([pixel_format(false, false), pixel_format(false, true), pixel_format(true, false), pixel_format(true, true)], [fourcc(b"420v"), fourcc(b"420f"), fourcc(b"x420"), fourcc(b"xf20")]);
    }

    #[test]
    fn reconnect_is_off_unless_asked_and_the_last_flag_wins() {
        assert!(!Args::default().reconnect && !parse(&[]).unwrap().reconnect && !parse(&["--no-reconnect"]).unwrap().reconnect);
        assert!(parse(&["--reconnect"]).unwrap().reconnect && parse(&["--reconnect", "--mute"]).unwrap().reconnect);
        assert!(!parse(&["--reconnect", "--no-reconnect"]).unwrap().reconnect && parse(&["--no-reconnect", "--reconnect"]).unwrap().reconnect);
    }

    #[test]
    fn every_windows_only_option_says_so() {
        for (o, takes, _) in UNSUPPORTED {
            let e = if *takes { err(&[o, "x"]) } else { err(&[o]) };
            assert!(e.contains(o) && e.contains("not supported on macOS yet"), "{e}");
        }
    }

    #[test]
    fn bad_values_and_unknown_options_are_errors() {
        assert!(err(&["--volume", "1.5"]).contains("between 0 and 1"));
        assert!(err(&["--size", "1920"]).contains("WxH") && err(&["--size", "0x5"]).contains("zero"));
        assert!(err(&["--codec", "av1"]).contains("auto, h264 or hevc"));
        assert!(err(&["--bitrate", "5"]).contains("bitrate"));
        assert!(err(&["--packet-size", "1000"]).contains("multiple of 16"));
        assert!(err(&["--seconds"]).contains("needs a value"));
        assert!(err(&["--frobnicate", "1"]).contains("unknown play option"));
        assert!(err(&["--monitor", "third"]).contains("primary or secondary"));
    }

    #[test]
    fn the_bitrate_follows_size_and_fps() {
        assert_eq!(bitrate(&Args::default()), 10_000);
        assert_eq!(bitrate(&Args { size: (1920, 1080), ..Args::default() }), 22_500);
        assert_eq!(bitrate(&Args { bitrate_kbps: Some(7000), ..Args::default() }), 7000);
    }
}
