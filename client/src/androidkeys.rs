//! Android hardware-keyboard keys to Windows virtual-key codes and the key packets (SPEC input 2), without Android in it. The JNI glue only passes KEYCODE_* and up/down.
use crate::input::{self, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};

/// The Windows VK for an Android KEYCODE_*; None for keys the host has no use for (volume, back, home ...).
pub fn vk(code: i32) -> Option<u8> {
    Some(match code {
        7..=16 => 0x30 + (code - 7) as u8,       // 0..9
        29..=54 => 0x41 + (code - 29) as u8,     // A..Z
        131..=142 => 0x70 + (code - 131) as u8,  // F1..F12
        144..=153 => 0x60 + (code - 144) as u8,  // numpad 0..9
        19 => 0x26, 20 => 0x28, 21 => 0x25, 22 => 0x27, // dpad keys are the arrow keys on a keyboard
        55 => 0xBC, 56 => 0xBE, 57 => 0xA4, 58 => 0xA5, 59 => 0xA0, 60 => 0xA1,
        61 => 0x09, 62 => 0x20, 66 => 0x0D, 67 => 0x08, 68 => 0xC0, 69 => 0xBD, 70 => 0xBB,
        71 => 0xDB, 72 => 0xDD, 73 => 0xDC, 74 => 0xBA, 75 => 0xDE, 76 => 0xBF,
        92 => 0x21, 93 => 0x22, 111 => 0x1B, 112 => 0x2E, 113 => 0xA2, 114 => 0xA3, 115 => 0x14,
        116 => 0x91, 117 => 0x5B, 118 => 0x5C, 120 => 0x2C, 121 => 0x13, 122 => 0x24, 123 => 0x23, 124 => 0x2D,
        143 => 0x90, 154 => 0x6F, 155 => 0x6A, 156 => 0x6D, 157 => 0x6B, 158 => 0x6E, 160 => 0x0D,
        _ => return None,
    })
}

/// Left and right of shift, ctrl, alt, meta; pair n carries the n-th MOD_* bit.
const MODS: [u8; 8] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C];

/// Keeps every key that is down (the key packet carries the held modifiers, and a stop must lift them all) and makes the packets.
pub struct Keyboard {
    down: [bool; 256],
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard { down: [false; 256] }
    }
}

impl Keyboard {
    /// The packet for one key event; None for a key with no VK. Auto-repeats arrive as further downs, as on Windows.
    pub fn key(&mut self, code: i32, down: bool) -> Option<Vec<u8>> {
        let vk = vk(code)?;
        self.down[usize::from(vk)] = down;
        Some(input::key(vk, down, 0, self.mods()))
    }

    fn mods(&self) -> u8 {
        [MOD_SHIFT, MOD_CTRL, MOD_ALT, MOD_META].iter().enumerate().filter(|(i, _)| self.down[usize::from(MODS[i * 2])] || self.down[usize::from(MODS[i * 2 + 1])]).fold(0, |m, (_, b)| m | b)
    }

    /// Key ups for every key still down (the stream is stopping or the app goes to the background); the caller sends them.
    pub fn release_all(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for vk in 0..=255u8 {
            if std::mem::take(&mut self.down[usize::from(vk)]) {
                out.push(input::key(vk, false, 0, self.mods()));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_function_keys_and_arrows() {
        assert_eq!(vk(29), Some(b'A'));
        assert_eq!(vk(54), Some(b'Z'));
        assert_eq!(vk(7), Some(b'0'));
        assert_eq!(vk(16), Some(b'9'));
        assert_eq!(vk(131), Some(0x70));
        assert_eq!(vk(142), Some(0x7B));
        assert_eq!(vk(21), Some(0x25));
        assert_eq!(vk(4), None, "Back leaves the stream, it is not sent");
        assert_eq!(vk(24), None, "volume");
    }

    #[test]
    fn modifiers_ride_on_the_following_keys_and_are_released() {
        let mut k = Keyboard::default();
        let m = |p: &Vec<u8>| p[8 + 3]; // body: flags, vk, 0x80, modifiers
        assert_eq!(m(&k.key(59, true).unwrap()), MOD_SHIFT, "the shift press itself already carries it");
        assert_eq!(m(&k.key(113, true).unwrap()), MOD_SHIFT | MOD_CTRL);
        assert_eq!(m(&k.key(29, true).unwrap()), MOD_SHIFT | MOD_CTRL);
        k.key(59, false);
        assert_eq!(m(&k.key(29, false).unwrap()), MOD_CTRL);
        assert_eq!(k.release_all().len(), 1, "only ctrl is still down");
        assert_eq!(m(&k.key(29, true).unwrap()), 0);
        k.key(118, true);
        k.key(117, true);
        k.key(117, false);
        assert_eq!(m(&k.key(29, true).unwrap()), MOD_META, "right meta still held");
    }

    #[test]
    fn release_all_lifts_every_key_that_is_down_once() {
        let mut k = Keyboard::default();
        k.key(29, true);
        k.key(30, true);
        k.key(66, true);
        k.key(30, false);
        let ups: Vec<u8> = k.release_all().iter().map(|p| p[8 + 1]).collect();
        assert_eq!(ups, [0x0D, b'A'], "Enter and A, by VK (by VK), not the B that was lifted");
        assert!(k.release_all().is_empty());
    }
}
