//! Receive-path options, for measuring them one at a time: `SOLCLIENT_RX_OPT` is a comma list of `timeout`, `rcvbuf`,
//! `prio` (or `all`). Unset: today's behaviour. A part is kept only if a measurement says it helps.
use crate::Result;
use std::net::UdpSocket;
use std::time::Duration;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RxOpts {
    /// Set the socket read timeout only when the wanted value changes, not before every datagram.
    pub timeout: bool,
    /// A larger socket receive buffer (`RCVBUF`) on the video socket.
    pub rcvbuf: bool,
    /// The video receive thread one step above normal priority.
    pub prio: bool,
}

/// An unknown token is an error: a misspelt switch must not quietly measure the baseline.
pub fn parse(s: &str) -> Result<RxOpts> {
    let mut o = RxOpts::default();
    for t in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        match t {
            "timeout" => o.timeout = true,
            "rcvbuf" => o.rcvbuf = true,
            "prio" => o.prio = true,
            "all" => o = RxOpts { timeout: true, rcvbuf: true, prio: true },
            _ => return Err(format!("SOLCLIENT_RX_OPT: unknown option {t:?} (timeout, rcvbuf, prio, all)").into()),
        }
    }
    Ok(o)
}

pub fn from_env() -> Result<RxOpts> {
    parse(&std::env::var("SOLCLIENT_RX_OPT").unwrap_or_default())
}

/// Video socket receive buffer. Windows gives a UDP socket 64 KiB by default, about 7 ms of the 75 Mbit/s (9.4 MB/s) that
/// `play --size 1920x1080 --fps 200` asks for, and an IDR frame at that rate is several hundred KB sent back to back: a
/// receive thread that is descheduled for a few ms would lose datagrams, which FEC then has to repair or an IDR has to
/// replace. 2 MiB is about 220 ms at that rate and several IDR frames, small next to memory, and a buffer that deep never
/// queues in steady state (the thread drains it at once). More would only hide a stalled thread.
pub const RCVBUF: usize = 2 << 20;

/// Waits at most this long for the next datagram: until the hold on a reorder gap runs out (rounded up to a whole
/// millisecond, which is what Windows takes), else `idle`. Pure, so the "only when it changes" rule can be tested.
pub fn wanted_timeout(hold_elapsed: Option<Duration>, idle: Duration, hold: Duration) -> Duration {
    hold_elapsed.map_or(idle, |e| Duration::from_millis(hold.saturating_sub(e).as_micros().div_ceil(1000).max(1) as u64))
}

/// `set_read_timeout(want)`, skipped when `current` already is `want` and `only_on_change` is on.
pub fn apply_timeout(sock: &UdpSocket, want: Duration, current: &mut Option<Duration>, only_on_change: bool) -> Result<()> {
    if only_on_change && *current == Some(want) {
        return Ok(());
    }
    sock.set_read_timeout(Some(want))?;
    *current = Some(want);
    Ok(())
}

/// Asks for `bytes` of receive buffer and returns what the system granted (0 when it cannot be read back).
#[cfg(windows)]
pub fn set_rcvbuf(sock: &UdpSocket, bytes: usize) -> Result<usize> {
    use std::os::windows::io::AsRawSocket;
    use windows::core::PSTR;
    use windows::Win32::Networking::WinSock::{getsockopt, setsockopt, SOCKET, SOL_SOCKET, SO_RCVBUF};
    let s = SOCKET(sock.as_raw_socket() as usize);
    unsafe {
        let want = (bytes as i32).to_ne_bytes();
        if setsockopt(s, SOL_SOCKET, SO_RCVBUF, Some(&want)) != 0 {
            return Err(format!("setsockopt(SO_RCVBUF): {}", std::io::Error::last_os_error()).into());
        }
        let (mut got, mut len) = (0i32, 4i32);
        if getsockopt(s, SOL_SOCKET, SO_RCVBUF, PSTR(&mut got as *mut i32 as *mut u8), &mut len) != 0 {
            return Ok(0);
        }
        Ok(got.max(0) as usize)
    }
}

#[cfg(not(windows))]
pub fn set_rcvbuf(_: &UdpSocket, _: usize) -> Result<usize> {
    Ok(0)
}

/// The calling thread one step above normal (THREAD_PRIORITY_ABOVE_NORMAL). Not higher: the receive thread sleeps in
/// recv almost all the time, so it needs only to win the CPU promptly when a datagram arrives; HIGHEST or time-critical
/// would also let it starve the player, audio and input threads when it spins on a flood or a burst.
#[cfg(windows)]
pub fn raise_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) } {
        eprintln!("receive thread priority not raised: {e}");
    }
}

#[cfg(not(windows))]
pub fn raise_priority() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_env_list_picks_parts() {
        assert_eq!(parse("").unwrap(), RxOpts::default());
        assert_eq!(parse("timeout, prio").unwrap(), RxOpts { timeout: true, rcvbuf: false, prio: true });
        assert_eq!(parse("all").unwrap(), RxOpts { timeout: true, rcvbuf: true, prio: true });
        assert!(parse("timeouts").unwrap_err().to_string().contains("unknown option"));
    }

    #[test]
    fn the_wanted_timeout_is_whole_milliseconds_and_never_zero() {
        let (idle, hold) = (Duration::from_millis(100), Duration::from_millis(10));
        assert_eq!(wanted_timeout(None, idle, hold), idle);
        assert_eq!(wanted_timeout(Some(Duration::from_micros(2_500)), idle, hold), Duration::from_millis(8));
        assert_eq!(wanted_timeout(Some(Duration::from_millis(10)), idle, hold), Duration::from_millis(1));
        assert_eq!(wanted_timeout(Some(Duration::from_secs(1)), idle, hold), Duration::from_millis(1));
    }

    #[test]
    fn the_timeout_is_set_only_when_it_changes() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut cur = None;
        apply_timeout(&sock, Duration::from_millis(100), &mut cur, true).unwrap();
        // Change it behind the helper's back: a skipped call leaves the socket's value alone, a forced one restores it.
        sock.set_read_timeout(Some(Duration::from_millis(7))).unwrap();
        apply_timeout(&sock, Duration::from_millis(100), &mut cur, true).unwrap();
        assert_eq!(sock.read_timeout().unwrap(), Some(Duration::from_millis(7)));
        apply_timeout(&sock, Duration::from_millis(100), &mut cur, false).unwrap();
        assert_eq!(sock.read_timeout().unwrap(), Some(Duration::from_millis(100)));
        apply_timeout(&sock, Duration::from_millis(9), &mut cur, true).unwrap();
        assert_eq!(sock.read_timeout().unwrap(), Some(Duration::from_millis(9)));
    }

    #[cfg(windows)]
    #[test]
    fn the_receive_buffer_is_granted_and_read_back() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let got = set_rcvbuf(&sock, RCVBUF).unwrap();
        assert!(got >= 64 * 1024, "granted {got}");
    }
}
