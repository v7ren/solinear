//! Wake-on-LAN magic packet: 6 bytes of 0xFF, then the MAC 16 times, sent by UDP to port 9.
use crate::Result;

pub const PORT: u16 = 9;

/// `aa:bb:cc:dd:ee:ff` or `aa-bb-cc-dd-ee-ff` (one kind of separator). The all-zero MAC is refused: hosts report it when they have none.
pub fn parse_mac(s: &str) -> Result<[u8; 6]> {
    let sep = if s.contains('-') { '-' } else { ':' };
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2 || !p.chars().all(|c| c.is_ascii_hexdigit())) {
        return Err(format!("{s:?} is not a MAC address (aa:bb:cc:dd:ee:ff)").into());
    }
    let mut mac = [0u8; 6];
    for (b, p) in mac.iter_mut().zip(&parts) {
        *b = u8::from_str_radix(p, 16).map_err(|_| format!("{s:?} is not a MAC address (aa:bb:cc:dd:ee:ff)"))?;
    }
    if mac == [0; 6] {
        return Err("the MAC address is all zeros".into());
    }
    if mac[0] & 1 == 1 {
        return Err("a multicast or broadcast address is not a host's MAC".into());
    }
    Ok(mac)
}

pub fn magic_packet(mac: &[u8; 6]) -> [u8; 102] {
    let mut p = [0xff; 102];
    for chunk in p[6..].as_chunks_mut::<6>().0 {
        *chunk = *mac;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macs_with_colons_or_dashes() {
        let want = [0xaa, 0xbb, 0xcc, 0x0d, 0xee, 0xf1];
        assert_eq!(parse_mac("aa:bb:cc:0d:ee:f1").unwrap(), want);
        assert_eq!(parse_mac("AA-BB-CC-0D-EE-F1").unwrap(), want);
    }

    #[test]
    fn bad_macs_and_the_zero_mac_are_refused() {
        for bad in ["", "aa:bb:cc:dd:ee", "aa:bb:cc:dd:ee:ff:00", "aa:bb:cc:dd:ee:fg", "aa:bb-cc:dd:ee:ff", "a:bb:cc:dd:ee:ff", "+a:bb:cc:dd:ee:ff", "aabbccddeeff", "00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff", "01:00:5e:00:00:01", "00-00-00-00-00-00", "my-pc"] {
            assert!(parse_mac(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn packet_is_six_ff_and_sixteen_macs() {
        let mac = [1, 2, 3, 4, 5, 6];
        let p = magic_packet(&mac);
        assert_eq!(&p[..6], &[0xff; 6]);
        assert!(p[6..].chunks(6).all(|c| c == mac) && p.len() == 6 + 16 * 6);
    }
}
