//! UTF-16 to text for the window's text input. Windows hands out UTF-16 units; the host wants whole characters (`input::text`).
//! A character outside the BMP is two units (high, then low surrogate). A surrogate without its partner is dropped, never sent as garbage.

/// Feeds WM_CHAR units one by one.
#[derive(Default)]
pub struct Utf16 {
    high: Option<u16>,
}

impl Utf16 {
    pub const fn new() -> Utf16 {
        Utf16 { high: None }
    }

    /// The character this unit completes, if any. A high surrogate waits for its low one; any other unit while one waits
    /// (and a low one with nothing waiting) drops the lone surrogate.
    pub fn push(&mut self, unit: u16) -> Option<char> {
        match (self.high.take(), unit) {
            (Some(h), 0xDC00..=0xDFFF) => char::decode_utf16([h, unit]).next()?.ok(),
            (_, 0xD800..=0xDBFF) => {
                self.high = Some(unit);
                None
            }
            (_, 0xDC00..=0xDFFF) => None,
            _ => char::from_u32(unit.into()),
        }
    }
}

/// A whole UTF-16 string (an IME result) with every lone surrogate left out.
pub fn decode(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied()).filter_map(Result::ok).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(units: &[u16]) -> String {
        let mut a = Utf16::new();
        units.iter().filter_map(|&u| a.push(u)).collect()
    }

    #[test]
    fn bmp_and_surrogate_pair() {
        assert_eq!(feed(&[0x41, 0x65E5, 0x00E9]), "A日é");
        assert_eq!(feed(&[0xD83D, 0xDE00]), "😀"); // U+1F600
        assert_eq!(feed(&[0xD83D, 0xDE00, 0x61]), "😀a");
    }

    #[test]
    fn lone_reversed_and_split_surrogates_are_dropped() {
        assert_eq!(feed(&[0xD83D]), "");
        assert_eq!(feed(&[0xDE00]), "");
        assert_eq!(feed(&[0xDE00, 0xD83D]), "");
        assert_eq!(feed(&[0xD83D, 0x61, 0xDE00]), "a"); // pair split by another character: both halves go
        assert_eq!(feed(&[0xD83D, 0xD83D, 0xDE00]), "😀"); // the first lone high goes, the second pairs
    }

    #[test]
    fn whole_strings() {
        assert_eq!(decode(&"日本😀".encode_utf16().collect::<Vec<_>>()), "日本😀");
        assert_eq!(decode(&[0x61, 0xD83D, 0x62, 0xDE00, 0x63]), "abc");
        assert_eq!(decode(&[]), "");
    }
}
