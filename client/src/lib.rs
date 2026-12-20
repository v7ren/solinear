//! solclient: our own game-stream client. Protocol facts live in client/SPEC.md.
pub mod annexb;
pub mod audioring;
pub mod androidkeys;
pub mod androidnal;
pub mod androidopts;
pub mod androidpads;
pub mod apps;
pub mod av1;
pub mod audio;
pub mod bench;
pub mod bitrate;
pub mod clip;
pub mod control;
pub mod fec;
pub mod gamepad;
pub mod http;
pub mod identity;
pub mod input;
pub mod mdns;
pub mod macinput;
pub mod mackeys;
pub mod macpads;
pub mod mousecap;
pub mod netsim;
pub mod overlay;
pub mod pads;
pub mod playargs;
pub mod rawpads;
pub mod reconnect;
pub mod ogg;
pub mod opusms;
pub mod pair;
pub mod rtsp;
pub mod rxopt;
pub mod serverinfo;
pub mod syskeys;
pub mod text;
pub mod touch;
pub mod session;
pub mod shortcuts;
pub mod surround;
pub mod stream;
pub mod tls;
pub mod video;
pub mod wake;
#[cfg(windows)]
pub mod slot;
#[cfg(windows)]
pub mod win;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(target_os = "android")]
pub mod android;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;
