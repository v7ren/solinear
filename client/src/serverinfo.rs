use crate::http::{common_query, Transport};
use crate::Result;
use quick_xml::events::Event;
use rand::RngCore;
use std::collections::HashMap;

/// A non-200 status the host answered with, sorted into the cases a caller acts on.
#[derive(Debug, PartialEq)]
pub enum HostError {
    /// 401: our certificate is not in the host's paired list.
    NotPaired,
    /// 400 "already running": another app (another client's session) holds the host; quit it first.
    Busy,
    Other { status: i32, message: String },
}

impl HostError {
    fn from_reply(status: i32, message: &str) -> HostError {
        match status {
            401 => HostError::NotPaired,
            400 if message.contains("already running") => HostError::Busy,
            _ => HostError::Other { status, message: message.into() },
        }
    }
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::NotPaired => f.write_str("not paired with this host (status 401): run solclient pair"),
            HostError::Busy => f.write_str("the host is busy with another app: quit it first"),
            HostError::Other { status, message } => write!(f, "host answered status {status}: {message}"),
        }
    }
}
impl std::error::Error for HostError {}

/// A parsed `<root status_code=..>` reply: the status plus every direct child as name -> text.
pub struct Reply {
    pub status: i32,
    pub message: String,
    pub fields: HashMap<String, String>,
}

impl Reply {
    pub fn parse(xml: &[u8]) -> Result<Reply> {
        let mut r = quick_xml::Reader::from_reader(xml);
        let (mut status, mut message) = (None, String::new());
        let mut fields = HashMap::new();
        let mut cur: Option<String> = None;
        let mut buf = Vec::new();
        loop {
            match r.read_event_into(&mut buf)? {
                Event::Start(e) | Event::Empty(e) if e.name().as_ref() == b"root" => {
                    for a in e.attributes() {
                        let a = a?;
                        let v = a.unescape_value()?.into_owned();
                        match a.key.as_ref() {
                            // Some servers send 4294967295 for -1: parse wide, truncate to 32 bits.
                            b"status_code" => status = Some(v.trim().parse::<i64>()? as i32),
                            b"status_message" => message = v,
                            _ => {}
                        }
                    }
                }
                Event::Start(e) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                    fields.entry(name.clone()).or_insert_with(String::new);
                    cur = Some(name);
                }
                Event::Empty(e) => {
                    fields.entry(String::from_utf8_lossy(e.name().as_ref()).into_owned()).or_insert_with(String::new);
                }
                Event::Text(t) => {
                    if let Some(c) = &cur {
                        fields.insert(c.clone(), t.unescape()?.trim().to_string());
                    }
                }
                Event::End(_) => cur = None,
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        Ok(Reply { status: status.ok_or("reply has no status_code")?, message, fields })
    }

    /// Like `parse`, but a status other than 200 becomes an error carrying the host's message.
    pub fn parse_ok(xml: &[u8]) -> Result<Reply> {
        let r = Self::parse(xml)?;
        if r.status != 200 {
            return Err(HostError::from_reply(r.status, &r.message).into());
        }
        Ok(r)
    }

    fn text(&self, k: &str) -> &str {
        self.fields.get(k).map(String::as_str).unwrap_or("")
    }

    fn num<T: std::str::FromStr + Default>(&self, k: &str) -> T {
        self.text(k).parse().unwrap_or_default()
    }
}

/// `ServerCodecModeSupport` bit: HEVC Main10 (SPEC).
pub const HEVC_MAIN10: u32 = 0x200;
/// `ServerCodecModeSupport` bit: AV1 Main 8-bit (SPEC).
pub const AV1_MAIN8: u32 = 0x10000;

#[derive(Debug, Clone, PartialEq)]
pub struct ServerInfo {
    pub hostname: String,
    pub appversion: String,
    pub gfe_version: String,
    pub uniqueid: String,
    pub https_port: u16,
    pub external_port: Option<u16>,
    pub max_luma_pixels_hevc: u64,
    pub mac: String,
    pub local_ip: String,
    pub codec_support: u32,
    pub permission: u32,
    pub paired: bool,
    pub current_game: u32,
    pub state: String,
}

impl ServerInfo {
    pub fn parse(xml: &[u8]) -> Result<ServerInfo> {
        let r = Reply::parse_ok(xml)?;
        for k in ["appversion", "uniqueid", "state"] {
            if r.text(k).is_empty() {
                return Err(format!("server info lacks <{k}>").into());
            }
        }
        let hostname = if r.text("hostname").is_empty() { "UNKNOWN" } else { r.text("hostname") };
        let state = r.text("state").to_string();
        Ok(ServerInfo {
            hostname: hostname.into(),
            appversion: r.text("appversion").into(),
            gfe_version: r.text("GfeVersion").into(),
            uniqueid: r.text("uniqueid").into(),
            https_port: r.text("HttpsPort").parse().unwrap_or(47984),
            external_port: r.text("ExternalPort").parse().ok(),
            max_luma_pixels_hevc: r.num("MaxLumaPixelsHEVC"),
            mac: r.text("mac").into(),
            local_ip: r.text("LocalIP").into(),
            codec_support: r.num("ServerCodecModeSupport"),
            permission: r.num("Permission"),
            paired: r.text("PairStatus") == "1",
            // Only meaningful while the host is busy.
            current_game: if state.ends_with("_SERVER_BUSY") { r.num("currentgame") } else { 0 },
            state,
        })
    }
}

pub fn fetch(t: &mut dyn Transport, tls: bool, uniqueid: &str, rng: &mut impl RngCore) -> Result<ServerInfo> {
    let q = common_query(uniqueid, rng);
    ServerInfo::parse(&t.get(tls, &format!("/serverinfo?{q}"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_host_reply() {
        let s = ServerInfo::parse(include_bytes!("../tests/fixtures/serverinfo.xml")).unwrap();
        assert_eq!(s.hostname, "solclient-lab-host");
        assert_eq!(s.appversion, "7.1.431.-1");
        assert_eq!(s.uniqueid, "C751F2A6-541F-4F09-D68E-0C94729443A0");
        assert_eq!((s.https_port, s.external_port), (63984, Some(63989)));
        assert_eq!(s.codec_support, 2032385);
        assert_eq!(s.max_luma_pixels_hevc, 1869449984);
        assert!(!s.paired);
        assert_eq!(s.state, "SUNSHINE_SERVER_FREE");
    }

    #[test]
    fn errors_and_wrapped_status() {
        let e = ServerInfo::parse(br#"<root status_code="401" status_message="no"/>"#).unwrap_err();
        assert!(e.to_string().contains("401"));
        assert_eq!(e.downcast_ref::<HostError>(), Some(&HostError::NotPaired));
        let busy = br#"<root status_code="400" status_message="An app is already running on this host"/>"#;
        assert_eq!(Reply::parse_ok(busy).err().unwrap().downcast_ref::<HostError>(), Some(&HostError::Busy));
        let other = br#"<root status_code="503" status_message="No running app to resume"/>"#;
        assert_eq!(
            Reply::parse_ok(other).err().unwrap().downcast_ref::<HostError>(),
            Some(&HostError::Other { status: 503, message: "No running app to resume".into() })
        );
        assert_eq!(Reply::parse(br#"<root status_code="4294967295"/>"#).unwrap().status, -1);
        assert!(ServerInfo::parse(br#"<root status_code="200"><state>X</state></root>"#).is_err());
    }
}
