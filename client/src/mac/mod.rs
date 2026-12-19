//! macOS front end, never run: VideoToolbox hardware decode, an NSWindow with a layer-backed view, Opus through AudioToolbox, AudioQueue output, GameController pads. See NOTES "macOS backend".
pub mod audio_out;
pub mod capture;
pub mod decode;
pub mod opus;
pub mod pads;
pub mod play;
pub mod present;
#[doc(hidden)]
pub mod sys;
