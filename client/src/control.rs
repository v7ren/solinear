//! Control channel over ENet, SPEC.md "Control channel" (the encrypted generation only).
use crate::{input, Result};
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce, Tag};
use rusty_enet::{Event, Host, HostSettings, Packet, PeerID};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const CHANNELS: usize = 0x30;
const PING_EVERY: Duration = Duration::from_millis(100);
const TYPE_IDR: u16 = 0x0302;
const TYPE_RFI: u16 = 0x0301;
const TYPE_START_B: u16 = 0x0307;
const TYPE_PING: u16 = 0x0200;
const TYPE_INPUT: u16 = 0x0206;
/// Bounds the tap so a long stream does not grow it forever.
const TAP_LIMIT: usize = 64;

/// The host's HDR mode message (SPEC control 0x010e, 27 bytes; bytes after the 27th are ignored, like rumble's): HDR on or off for the encode session, and the display's mastering
/// metadata. Chromaticities are in 1/50000 (50000 = 1.0), max luminance in nits, min luminance in 1/10000 nit; the light levels are nits, 0 when unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HdrInfo {
    pub enabled: bool,
    /// Red, green, blue (x, y).
    pub primaries: [(u16, u16); 3],
    pub white_point: (u16, u16),
    pub max_luminance: u16,
    pub min_luminance: u16,
    pub max_cll: u16,
    pub max_fall: u16,
    pub max_full_frame: u16,
}

impl HdrInfo {
    /// None for fewer than SPEC's 27 bytes (a short payload is not guessed at).
    fn parse(p: &[u8]) -> Option<HdrInfo> {
        if p.len() < 27 {
            return None;
        }
        let u = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
        let xy = |i: usize| (u(i), u(i + 2));
        Some(HdrInfo { enabled: p[0] != 0, primaries: [xy(1), xy(5), xy(9)], white_point: xy(13), max_luminance: u(17), min_luminance: u(19), max_cll: u(21), max_fall: u(23), max_full_frame: u(25) })
    }
}

#[derive(Debug, PartialEq)]
pub enum HostMessage {
    Termination { code: u32 },
    Rumble { controller: u16, low: u16, high: u16 },
    HdrMode(HdrInfo),
    Other { ty: u16, data: Vec<u8> },
}

impl HostMessage {
    fn decode(ty: u16, p: &[u8]) -> HostMessage {
        let u16_at = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
        match ty {
            0x0109 if p.len() >= 4 => HostMessage::Termination { code: u32::from_be_bytes(p[..4].try_into().unwrap()) },
            0x010b if p.len() >= 10 => HostMessage::Rumble { controller: u16_at(4), low: u16_at(6), high: u16_at(8) },
            0x010e if p.len() >= 27 => HostMessage::HdrMode(HdrInfo::parse(p).expect("27 bytes")),
            _ => HostMessage::Other { ty, data: p.to_vec() },
        }
    }
}

/// byte 10 is 'C' client to host, 'H' host to client.
fn nonce(seq: u32, dir: u8) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(&seq.to_le_bytes());
    n[10] = dir;
    n[11] = b'C';
    n
}

/// The 0x0301 payload (SPEC control 1.8, 24 bytes, LE): first lost frame at 0, the last frame of the range (the newest received) at 8, the rest zero (the host reads both as 64-bit integers).
pub fn rfi_payload(first: u32, last: u32) -> [u8; 24] {
    let mut p = [0u8; 24];
    p[..4].copy_from_slice(&first.to_le_bytes());
    p[8..12].copy_from_slice(&last.to_le_bytes());
    p
}

/// Client-to-host envelope: type 1, length, seq, tag, ciphertext of (type, payload length, payload).
pub fn seal(key: &[u8; 16], seq: u32, ty: u16, payload: &[u8]) -> Result<Vec<u8>> {
    let len = u16::try_from(4 + 16 + 4 + payload.len()).map_err(|_| "control payload too large for its 16-bit length")?;
    let mut inner = [&ty.to_le_bytes()[..], &(payload.len() as u16).to_le_bytes(), payload].concat();
    let tag = Aes128Gcm::new(key.into()).encrypt_in_place_detached(Nonce::from_slice(&nonce(seq, b'C')), b"", &mut inner).expect("GCM seal");
    let mut out = vec![1, 0];
    out.extend(len.to_le_bytes());
    out.extend(seq.to_le_bytes());
    out.extend(tag);
    out.extend(inner);
    Ok(out)
}

/// Host-to-client envelope to (sequence, message). A bad tag or a runt is an error: the caller drops it.
pub fn open(key: &[u8; 16], pkt: &[u8]) -> Result<(u32, HostMessage)> {
    if pkt.len() < 24 || pkt[..2] != [1, 0] || u16::from_le_bytes([pkt[2], pkt[3]]) as usize != pkt.len() - 4 {
        return Err("malformed control envelope".into());
    }
    let seq = u32::from_le_bytes(pkt[4..8].try_into().unwrap());
    let mut inner = pkt[24..].to_vec();
    Aes128Gcm::new(key.into())
        .decrypt_in_place_detached(Nonce::from_slice(&nonce(seq, b'H')), b"", &mut inner, Tag::from_slice(&pkt[8..24]))
        .map_err(|_| "control envelope failed authentication")?;
    if inner.len() < 4 || u16::from_le_bytes([inner[2], inner[3]]) as usize != inner.len() - 4 {
        return Err("malformed control message".into());
    }
    Ok((seq, HostMessage::decode(u16::from_le_bytes([inner[0], inner[1]]), &inner[4..])))
}

pub struct Control {
    host: Host<UdpSocket>,
    peer: PeerID,
    key: [u8; 16],
    seq: u32,
    next_ping: Instant,
    /// The first TAP_LIMIT envelopes sent (true) and received (false), for the recording test.
    pub tap: Vec<(bool, Vec<u8>)>,
    gone: bool,
    /// ENet's received-bytes counter at the last `heard`.
    seen_in: u32,
}

impl Control {
    /// Connects, then sends the two start messages. `data` is the connect data from RTSP SETUP.
    pub fn connect(addr: SocketAddr, data: u32, key: [u8; 16]) -> Result<Control> {
        let socket = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        let mut host = Host::new(socket, HostSettings { peer_limit: 1, channel_limit: CHANNELS, ..Default::default() })?;
        let peer = host.connect(addr, CHANNELS, data)?.id();
        let t0 = Instant::now();
        loop {
            match host.service()? {
                Some(Event::Connect { .. }) => break,
                Some(Event::Disconnect { .. }) => return Err("host refused the control connection".into()),
                Some(_) => {}
                None if t0.elapsed() > Duration::from_secs(10) => return Err("control connect timed out".into()),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        host.peer_mut(peer).set_timeout(2, 10_000, 10_000);
        host.flush();
        let mut c = Control { host, peer, key, seq: 0, next_ping: Instant::now(), tap: Vec::new(), gone: false, seen_in: 0 };
        c.send(0, TYPE_IDR, &[0, 0])?; // the first "start A" is an IDR request on the wire
        c.send(0, TYPE_START_B, &[0])?;
        Ok(c)
    }

    fn send(&mut self, channel: u8, ty: u16, payload: &[u8]) -> Result<()> {
        let env = seal(&self.key, self.seq, ty, payload)?;
        // A wrapped counter would reuse a GCM nonce under the same key.
        self.seq = self.seq.checked_add(1).ok_or("control sequence numbers exhausted")?;
        self.record(true, &env);
        self.host.peer_mut(self.peer).send(channel, &Packet::reliable(env))?;
        Ok(())
    }

    fn record(&mut self, sent: bool, env: &[u8]) {
        if self.tap.len() < TAP_LIMIT {
            self.tap.push((sent, env.to_vec()));
        }
    }

    pub fn request_idr(&mut self) -> Result<()> {
        self.send(1, TYPE_IDR, &[0, 0])
    }

    /// Reference frame invalidation request (SPEC control 1.8): lost frames lie between `first` and `last`, the newest frame received.
    pub fn request_rfi(&mut self, first: u32, last: u32) -> Result<()> {
        self.send(1, TYPE_RFI, &rfi_payload(first, last))
    }

    /// Sends one input packet (SPEC input 1) reliably. Only `play --send-input` calls this; no live input has been sent anywhere yet.
    /// Reliable also for the samples SPEC would send unreliable; a lost sample is harmless, a reliable one only queues.
    pub fn send_input(&mut self, packet: &[u8]) -> Result<()> {
        self.send(input::channel(packet), TYPE_INPUT, packet)
    }

    /// Call every few milliseconds: pumps ENet, sends the 100 ms ping, returns what the host sent.
    /// Err once the host is gone.
    pub fn poll(&mut self) -> Result<Vec<HostMessage>> {
        if self.gone {
            return Err("control channel disconnected".into());
        }
        let mut out = Vec::new();
        while let Some(ev) = self.host.service()? {
            match ev {
                Event::Receive { packet, .. } => {
                    self.record(false, packet.data());
                    // SPEC 1.5: a bad tag or runt may simply be discarded
                    if let Ok((_, m)) = open(&self.key, packet.data()) {
                        out.push(m);
                    }
                }
                // Hand over what arrived first (a termination usually precedes the disconnect); Err next call.
                Event::Disconnect { .. } if !out.is_empty() => {
                    self.gone = true;
                    return Ok(out);
                }
                // ENet has reset the peer by now: nothing it had queued can still arrive, and nothing can be sent to it.
                Event::Disconnect { .. } => {
                    self.gone = true;
                    return Err("control channel disconnected".into());
                }
                Event::Connect { .. } => {}
            }
        }
        if self.next_ping <= Instant::now() {
            self.next_ping = Instant::now() + PING_EVERY;
            self.send(0, TYPE_PING, &[4, 0, 0, 0, 0, 0, 0, 0])?;
        }
        Ok(out)
    }

    /// ENet's smoothed round trip to the host in whole ms (it times every reliable command, our 100 ms ping included, against its acknowledgement, no extra packets; its floor is 1).
    /// None until ENet has had a first acknowledgement: its variance starts at 0 (with the round trip at a placeholder 500) and is at least 1 from the first sample on.
    pub fn rtt_ms(&mut self) -> Option<u32> {
        let p = self.host.peer_mut(self.peer);
        (!p.round_trip_time_variance().is_zero()).then(|| p.round_trip_time().as_millis() as u32)
    }

    /// Whether any datagram came from the host since the last call (an acknowledgement of our 100 ms ping counts): ENet's received-bytes
    /// counter moved. ENet zeroes it about once a second, so one call may miss; ask every turn.
    pub fn heard(&mut self) -> bool {
        let n = self.host.peer_mut(self.peer).incoming_data_total();
        n != 0 && n != std::mem::replace(&mut self.seen_in, n)
    }

    /// Asks the host to end this session now (it stops it at once when it hears that, SPEC 1.6) without giving the `Control` up, and pumps
    /// ENet for up to `wait`. True once the peer is gone (the host answered, or it was dead already); while false, call again: ENet
    /// sends the request again only when pumped. Whatever was queued for the host (input too) is dropped by ENet, not sent.
    pub fn try_disconnect(&mut self, wait: Duration) -> bool {
        if !self.gone {
            self.host.peer_mut(self.peer).disconnect(0); // a no-op once it is under way
        }
        let t0 = Instant::now();
        while !self.gone {
            match self.host.service() {
                Ok(Some(Event::Disconnect { .. })) | Err(_) => self.gone = true,
                Ok(Some(_)) => {}
                Ok(None) if t0.elapsed() >= wait => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        self.gone
    }

    /// The peer is gone (it timed out, said goodbye, or was `forget`ed): nothing more can come of this session.
    pub fn is_gone(&self) -> bool {
        self.gone
    }

    /// This session was replaced by a resumed one: nothing is sent when it is dropped. A disconnect that reached the host now would end the new
    /// session, which the host ties to the same client (measured: each resume was ended 150 ms after it connected).
    pub fn forget(&mut self) {
        self.gone = true;
    }

    /// Clean stop; waits up to 2 s for the host to acknowledge.
    pub fn disconnect(mut self) {
        if self.gone {
            return;
        }
        self.host.peer_mut(self.peer).disconnect(0);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(2) {
            match self.host.service() {
                Ok(Some(Event::Disconnect { .. })) | Err(_) => {
                    self.gone = true;
                    return;
                }
                Ok(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

/// No way out leaves the host streaming to nobody: a `Control` dropped without `disconnect` (an error path, a reopened stream nobody
/// waits for any more) tells the host once, without waiting, unless that was asked already (ENet sends nothing then).
impl Drop for Control {
    fn drop(&mut self) {
        if !self.gone {
            self.host.peer_mut(self.peer).disconnect_now(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 16] = *b"0123456789abcdef";

    #[test]
    fn seal_layout_and_roundtrip_by_the_host_nonce() {
        let e = seal(&KEY, 7, TYPE_START_B, &[0]).unwrap();
        assert!(seal(&KEY, 7, TYPE_START_B, &[0; 70_000]).is_err());
        assert_eq!(e.len(), 24 + 5);
        assert_eq!(&e[..8], [1, 0, 25, 0, 7, 0, 0, 0]);
        // The host seals with 'H'; build one that way and open it.
        let mut inner = vec![0x09, 0x01, 4, 0, 0x80, 0x03, 0x00, 0x23];
        let tag = Aes128Gcm::new((&KEY).into()).encrypt_in_place_detached(Nonce::from_slice(&nonce(3, b'H')), b"", &mut inner).unwrap();
        let pkt = [&[1, 0, 28, 0, 3, 0, 0, 0][..], &tag, &inner].concat();
        assert_eq!(open(&KEY, &pkt).unwrap(), (3, HostMessage::Termination { code: 0x80030023 }));
        let mut bad = pkt.clone();
        bad[30] ^= 1;
        assert!(open(&KEY, &bad).is_err());
        assert!(open(&KEY, &pkt[..20]).is_err());
    }

    /// An ENet host on loopback that takes one control connection and, with `kick`, disconnects it at once. True: it saw the connection end.
    fn fake_host(kick: bool) -> (SocketAddr, std::thread::JoinHandle<bool>) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let mut host = Host::new(socket, HostSettings { peer_limit: 1, channel_limit: CHANNELS, ..Default::default() }).unwrap();
        let run = move || {
            let (t0, mut connected) = (Instant::now(), false);
            while t0.elapsed() < Duration::from_secs(5) {
                // An Err is Windows reporting the client's closed port (WSAECONNRESET) for something sent a moment ago: the next read goes on.
                match host.service().unwrap_or(None) {
                    Some(Event::Connect { peer, .. }) => {
                        connected = true;
                        if kick {
                            peer.disconnect(0);
                        }
                    }
                    Some(Event::Disconnect { .. }) => return connected,
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            false
        };
        (addr, std::thread::spawn(run))
    }

    #[test]
    fn a_control_dropped_without_a_word_still_tells_the_host() {
        let (addr, host) = fake_host(false);
        let c = Control::connect(addr, 0, KEY).unwrap();
        let t = Instant::now();
        drop(c);
        assert!(host.join().unwrap() && t.elapsed() < Duration::from_secs(2), "the host heard the disconnect at once, not by its timeout: {:?}", t.elapsed());
    }

    #[test]
    fn after_a_host_disconnect_nothing_waits_on_the_dead_peer() {
        let (addr, host) = fake_host(true);
        let mut c = Control::connect(addr, 0, KEY).unwrap();
        let t = Instant::now();
        let e = loop {
            match c.poll() {
                Err(e) => break e,
                Ok(_) => std::thread::sleep(Duration::from_millis(1)),
            }
            assert!(t.elapsed() < Duration::from_secs(5), "the disconnect never came");
        };
        assert_eq!(e.to_string(), "control channel disconnected");
        let t = Instant::now();
        assert!(c.try_disconnect(Duration::from_secs(2)));
        c.disconnect();
        assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
        assert!(host.join().unwrap());
    }

    #[test]
    fn input_packet_is_sealed_as_control_type_0206() {
        let pkt = input::mouse_move(0x1234, -2);
        let e = seal(&KEY, 9, TYPE_INPUT, &pkt).unwrap();
        // envelope: type 1, length 4+16+(4+12), seq 9 (all LE), then tag and ciphertext
        assert_eq!(&e[..8], [1, 0, 36, 0, 9, 0, 0, 0]);
        assert_eq!(e.len(), 24 + 4 + pkt.len());
        let mut inner = e[24..].to_vec();
        Aes128Gcm::new((&KEY).into()).decrypt_in_place_detached(Nonce::from_slice(&nonce(9, b'C')), b"", &mut inner, Tag::from_slice(&e[8..24])).unwrap();
        // inner: type 0x0206 LE, payload length 12 LE, the input packet untouched
        assert_eq!(&inner[..4], [0x06, 0x02, 12, 0]);
        assert_eq!(&inner[4..], pkt);
        assert_eq!(&e[8..24], &seal(&KEY, 9, TYPE_INPUT, &pkt).unwrap()[8..24]);
        // the host reads our own seal as if it were its message: wrong direction byte must fail
        let mut again = e[24..].to_vec();
        assert!(Aes128Gcm::new((&KEY).into()).decrypt_in_place_detached(Nonce::from_slice(&nonce(9, b'H')), b"", &mut again, Tag::from_slice(&e[8..24])).is_err());
    }

    #[test]
    fn host_messages_decode() {
        let rumble = [0xEE, 0xFF, 0xC0, 0, 1, 0, 0x34, 0x12, 0x78, 0x56];
        assert_eq!(HostMessage::decode(0x010b, &rumble), HostMessage::Rumble { controller: 1, low: 0x1234, high: 0x5678 });
        // the whole 0 to 0xFFFF range of both motors, and a payload longer than SPEC's 10 bytes
        let full = [0xEE, 0xFF, 0xC0, 0, 3, 0, 0xFF, 0xFF, 0, 0, 9, 9];
        assert_eq!(HostMessage::decode(0x010b, &full), HostMessage::Rumble { controller: 3, low: 0xFFFF, high: 0 });
        assert!(matches!(HostMessage::decode(0x010e, &[1; 27]), HostMessage::HdrMode(h) if h.enabled));
        assert_eq!(HostMessage::decode(0x5502, &[1]), HostMessage::Other { ty: 0x5502, data: vec![1] });
    }

    #[test]
    fn the_hdr_mode_message_is_read_field_by_field() {
        // BT.2020 primaries in 1/50000, D65 white, 1000 nit peak, 0.005 nit floor, MaxCLL 800, MaxFALL 400, full-frame 600; every field distinct.
        let mut p = vec![1];
        for v in [35400u16, 14600, 8500, 39850, 6550, 2300, 15635, 16450, 1000, 50, 800, 400, 600] {
            p.extend(v.to_le_bytes());
        }
        let h = HdrInfo::parse(&p).unwrap();
        assert_eq!(h, HdrInfo { enabled: true, primaries: [(35400, 14600), (8500, 39850), (6550, 2300)], white_point: (15635, 16450), max_luminance: 1000, min_luminance: 50, max_cll: 800, max_fall: 400, max_full_frame: 600 });
        assert_eq!(HostMessage::decode(0x010e, &p), HostMessage::HdrMode(h));
        // a longer payload (a newer host): the first 27 bytes are read
        p.extend([9; 5]);
        assert_eq!(HdrInfo::parse(&p), Some(h));
        p.truncate(27);
        // an SDR session: disabled, all zero
        assert_eq!(HostMessage::decode(0x010e, &[0; 27]), HostMessage::HdrMode(HdrInfo::default()));
        // the first byte is a flag: any non-zero value is on
        p[0] = 7;
        assert!(HdrInfo::parse(&p).unwrap().enabled);
    }

    #[test]
    fn a_short_or_empty_hdr_message_is_kept_as_it_came_and_never_panics() {
        for n in [0usize, 1, 2, 17, 26] {
            let p = vec![1u8; n];
            assert!(HdrInfo::parse(&p).is_none(), "{n} bytes");
            assert_eq!(HostMessage::decode(0x010e, &p), HostMessage::Other { ty: 0x010e, data: p }, "{n} bytes");
        }
    }
}
