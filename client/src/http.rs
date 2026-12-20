use crate::Result;
use rand::RngCore;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// One GET per connection; the host closes after each response.
pub trait Transport {
    fn get(&mut self, tls: bool, path_and_query: &str) -> Result<Vec<u8>>;
    /// `get` with this request's own read timeout (connecting is bounded anyway). A transport without sockets (replays) ignores it.
    fn get_within(&mut self, tls: bool, path_and_query: &str, _read: Duration) -> Result<Vec<u8>> {
        self.get(tls, path_and_query)
    }
    /// One POST with a text body (the clipboard push, SPEC 11); only `Net` has sockets.
    fn post(&mut self, _tls: bool, _path_and_query: &str, _body: &[u8]) -> Result<Vec<u8>> {
        Err("this transport cannot POST".into())
    }
    /// Trust exactly this host certificate (PEM) on later HTTPS requests.
    fn pin_host_cert(&mut self, cert_pem: &[u8]) -> Result<()>;
    /// The host the requests go to (None: a transport without one). The streaming session dials THIS host, not the one in the launch answer.
    fn host(&self) -> Option<&str> {
        None
    }
}

/// Whether `e` is a socket read timeout after the request was sent (as `Transport::get_within` reports it).
pub fn is_timeout(e: &crate::Error) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock))
}

/// "uniqueid=..&uuid=.." — the two parameters every request carries.
pub fn common_query(uniqueid: &str, rng: &mut impl RngCore) -> String {
    let mut u = [0u8; 16];
    rng.fill_bytes(&mut u);
    format!("uniqueid={uniqueid}&uuid={}", hex::encode_upper(u))
}

/// A host as an authority wants it: an IPv6 address in brackets.
pub fn host_header(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.into() }
}

pub fn get<S: Read + Write>(s: &mut S, host: &str, path: &str) -> Result<Vec<u8>> {
    // Writing includes the TLS handshake: a failure or timeout there is a string error, so only a read timeout after the request is `is_timeout`.
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").and_then(|()| s.flush()).map_err(|e| format!("sending the request: {e}"))?;
    read_response(s)
}

pub fn post<S: Read + Write>(s: &mut S, host: &str, path: &str, body: &[u8]) -> Result<Vec<u8>> {
    write!(s, "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
        .and_then(|()| s.write_all(body))
        .and_then(|()| s.flush())
        .map_err(|e| format!("sending the request: {e}"))?;
    read_response(s)
}

const MAX_RESPONSE: u64 = 8 << 20; // 8 MiB

pub fn read_response<R: Read>(r: R) -> Result<Vec<u8>> {
    let mut r = BufReader::new(r.take(MAX_RESPONSE + 64 * 1024)); // headers + body cap
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("HTTP status line: {:?}", line.trim_end()).into());
    }
    let mut len = None;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Err("response ended inside the headers".into());
        }
        let h = line.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = Some(v.trim().parse::<u64>()?);
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                // shortcut: chunked not supported, the host sends Content-Length; add if a host ever chunks
                return Err("Transfer-Encoding not supported".into());
            }
        }
    }
    let mut body = Vec::new();
    if len.is_some_and(|n| n > MAX_RESPONSE) {
        return Err("Content-Length above the 8 MiB limit".into());
    }
    match len {
        Some(n) => {
            r.take(n).read_to_end(&mut body)?;
            if body.len() as u64 != n {
                return Err("response body shorter than Content-Length".into());
            }
        }
        // A TLS peer that just closes (no close_notify) shows up as UnexpectedEof; the body is complete then.
        None => match r.read_to_end(&mut body) {
            Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(e.into()),
            _ => {}
        },
    }
    Ok(body)
}

/// A host that was just (re)started takes a few seconds to answer: the first serverinfo of a run is tried again for this long.
const FIRST_TRY_WINDOW: Duration = Duration::from_secs(5);

/// Whether a failed first serverinfo means "the host is not answering yet" (no connection, or an empty reply): worth another try.
/// A real HTTP status, a bad body and anything TLS or pairing are final. For plain-HTTP requests only: "sending the request"
/// also wraps a TLS handshake failure on a TLS request, which must not be retried.
fn is_not_up_yet(e: &crate::Error) -> bool {
    let s = e.to_string();
    s.starts_with("connecting to ") || s.starts_with("sending the request") || s == "HTTP status line: \"\""
        || e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::UnexpectedEof))
}

#[derive(Clone)]
pub struct Net {
    pub host: String,
    pub http_port: u16,
    pub https_port: u16,
    pub identity: Option<crate::identity::Identity>,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl Net {
    pub fn new(host: &str, http_port: u16, https_port: u16) -> Self {
        Net { host: host.trim_matches(['[', ']']).into(), http_port, https_port, identity: None, tls: None }
    }

    /// A Net ready for HTTPS to an already paired host, plus our client id. Learns the host's
    /// unique id and HTTPS port over HTTP, then pins the certificate saved by `pair`.
    pub fn paired(host: &str, http_port: u16, dir: &std::path::Path) -> Result<(Net, String)> {
        let id = crate::identity::Identity::load(dir).map_err(|e| format!("no client identity ({e}): run solclient pair"))?;
        let mut net = Net::new(host, http_port, 0);
        let end = std::time::Instant::now() + FIRST_TRY_WINDOW;
        let info = loop {
            match crate::serverinfo::fetch(&mut net, false, &id.uniqueid, &mut rand::thread_rng()) {
                Err(e) if is_not_up_yet(&e) && std::time::Instant::now() < end => std::thread::sleep(Duration::from_millis(500)),
                r => break r?,
            }
        };
        net.https_port = info.https_port;
        let cert = crate::identity::load_host_cert(dir, &info.uniqueid)?.ok_or("not paired with this host: run solclient pair")?;
        let uniqueid = id.uniqueid.clone();
        net.identity = Some(id);
        net.pin_host_cert(&cert)?;
        Ok((net, uniqueid))
    }
}

impl Net {
    /// One request; `read` is the socket's read timeout, None = wait for ever.
    fn request(&mut self, tls: bool, path: &str, read: Option<Duration>, body: Option<&[u8]>) -> Result<Vec<u8>> {
        let port = if tls { self.https_port } else { self.http_port };
        let addr = (self.host.as_str(), port).to_socket_addrs()?.next().ok_or("host did not resolve")?;
        // A string error, not the io one: a connect timeout must not look like "the request was sent, no answer" (`is_timeout`).
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("connecting to {addr}: {e}"))?;
        tcp.set_read_timeout(read)?;
        if body.is_some() {
            tcp.set_write_timeout(Some(Duration::from_secs(7)))?;
        }
        if !tls {
            let mut tcp = tcp;
            return send(&mut tcp, &host_header(&self.host), path, body);
        }
        let cfg = self.tls.clone().ok_or("no pinned host certificate")?;
        // The verifier ignores the name; any valid DNS name will do.
        let name = "solclient-host".try_into()?;
        let conn = rustls::ClientConnection::new(cfg, name)?;
        send(&mut rustls::StreamOwned::new(conn, tcp), &host_header(&self.host), path, body)
    }
}

fn send<S: Read + Write>(s: &mut S, host: &str, path: &str, body: Option<&[u8]>) -> Result<Vec<u8>> {
    match body {
        Some(b) => post(s, host, path, b),
        None => get(s, host, path),
    }
}

impl Transport for Net {
    fn get(&mut self, tls: bool, path: &str) -> Result<Vec<u8>> {
        // SPEC 1.4: no read timeout for launch, resume and cancel (display setup and teardown take seconds) when asked through `get`
        // (`session::start` and `quit` use `get_within` instead), nor for pairing phase 1, which waits for a person to type the PIN.
        let slow = path.contains("phrase=getservercert") || ["/launch?", "/resume?", "/cancel?"].iter().any(|p| path.starts_with(p));
        self.request(tls, path, (!slow).then_some(Duration::from_secs(7)), None)
    }

    fn get_within(&mut self, tls: bool, path: &str, read: Duration) -> Result<Vec<u8>> {
        self.request(tls, path, Some(read), None)
    }

    fn post(&mut self, tls: bool, path: &str, body: &[u8]) -> Result<Vec<u8>> {
        self.request(tls, path, Some(Duration::from_secs(7)), Some(body))
    }

    fn host(&self) -> Option<&str> {
        Some(&self.host)
    }

    fn pin_host_cert(&mut self, cert_pem: &[u8]) -> Result<()> {
        let id = self.identity.as_ref().ok_or("no client identity set for HTTPS")?;
        self.tls = Some(Arc::new(crate::tls::client_config(id, cert_pem)?));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_serverinfo_retries_only_a_host_not_up_yet() {
        let err = |s: &str| -> crate::Error { s.into() };
        assert!(is_not_up_yet(&err("connecting to [::1]:57989: Connection refused")));
        assert!(is_not_up_yet(&read_response(&b""[..]).unwrap_err()), "an empty reply");
        assert!(is_not_up_yet(&std::io::Error::from(std::io::ErrorKind::ConnectionReset).into()));
        assert!(!is_not_up_yet(&read_response(&b"HTTP/1.1 503 Busy\r\n\r\n"[..]).unwrap_err()), "a real status is final");
        assert!(!is_not_up_yet(&err("no client identity (x): run solclient pair")));
        assert!(!is_not_up_yet(&err("server info lacks <state>")));
    }

    #[test]
    fn content_length_is_honoured() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\ncontent-length: 5\r\n\r\nhelloEXTRA";
        assert_eq!(read_response(&raw[..]).unwrap(), b"hello");
    }

    #[test]
    fn reads_to_eof_without_length() {
        let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<root/>";
        assert_eq!(read_response(&raw[..]).unwrap(), b"<root/>");
    }

    #[test]
    fn rejects_oversized_and_chunked_responses() {
        let big = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", MAX_RESPONSE + 1);
        assert!(read_response(big.as_bytes()).is_err());
        let mut endless = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        endless.resize(endless.len() + MAX_RESPONSE as usize + 100_000, b'x');
        assert!(read_response(&endless[..]).unwrap().len() as u64 <= MAX_RESPONSE + 64 * 1024);
        assert!(read_response(&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"[..]).is_err());
    }

    #[test]
    fn a_post_carries_its_length_and_body() {
        struct Dup(Vec<u8>, &'static [u8]);
        impl Write for Dup {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Read for Dup {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.1.read(b)
            }
        }
        let mut d = Dup(Vec::new(), b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        post(&mut d, "h", "/actions/clipboard?type=text", "hé".as_bytes()).unwrap();
        let sent = String::from_utf8(d.0).unwrap();
        assert!(sent.starts_with("POST /actions/clipboard?type=text HTTP/1.1\r\n") && sent.contains("Content-Length: 3\r\n") && sent.ends_with("\r\n\r\nhé"), "{sent}");
    }

    #[test]
    fn rejects_http_errors_and_short_bodies() {
        assert!(read_response(&b"HTTP/1.1 404 Not Found\r\n\r\n<root/>"[..]).is_err());
        assert!(read_response(&b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc"[..]).is_err());
        assert!(read_response(&b"HTTP/1.1 200 OK\r\nContent-Le"[..]).is_err());
    }
}
