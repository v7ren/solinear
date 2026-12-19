//! DNS-SD lookup of `_nvstream._tcp` (SPEC.md section 2) over multicast DNS (RFC 6762, 6763). Pure: packets in, packets out.
use crate::Result;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const SERVICE: &str = "_nvstream._tcp.local";
const MAX_NAME: usize = 255;
const MAX_ADDRS: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum Rec {
    Ptr { owner: String, target: String },
    Srv { owner: String, target: String, port: u16 },
    Addr { owner: String, ip: IpAddr },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    pub name: String,
    pub port: u16,
    pub addrs: Vec<IpAddr>,
}

/// One PTR question for the service. The top bit of the class (RFC 6762 5.4) also asks for a unicast answer.
pub fn query() -> Vec<u8> {
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in SERVICE.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 12, 0x80, 1]);
    q
}

fn u16_at(p: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(p.get(at..at + 2).ok_or("truncated packet")?.try_into()?))
}

/// The dotted name at `at` and the offset after it in the record (after the first pointer, if any).
/// A pointer must point before itself, which rules out loops; the name is capped at 255 bytes.
fn name(p: &[u8], at: usize) -> Result<(String, usize)> {
    let (mut pos, mut end, mut out) = (at, None, String::new());
    loop {
        let len = *p.get(pos).ok_or("truncated name")? as usize;
        match len >> 6 {
            0 if len == 0 => return Ok((out, end.unwrap_or(pos + 1))),
            0 => {
                let label = p.get(pos + 1..pos + 1 + len).ok_or("truncated label")?;
                if label.iter().any(u8::is_ascii_control) {
                    return Err("control character in a name".into());
                }
                if out.len() + len + 1 > MAX_NAME {
                    return Err("name too long".into());
                }
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(&String::from_utf8_lossy(label));
                pos += 1 + len;
            }
            3 => {
                let to = (len & 0x3f) << 8 | *p.get(pos + 1).ok_or("truncated pointer")? as usize;
                if to >= pos {
                    return Err("name pointer does not point backwards".into());
                }
                end.get_or_insert(pos + 2);
                pos = to;
            }
            _ => return Err("reserved label type".into()),
        }
    }
}

/// The PTR, SRV, A and AAAA records of an answer packet (TXT and the rest are bounds-checked and skipped).
/// Err for a query, a truncated packet or a bad name.
pub fn parse(p: &[u8]) -> Result<Vec<Rec>> {
    if u16_at(p, 2)? & 0x8000 == 0 {
        return Err("not a response".into());
    }
    let mut at = 12;
    for _ in 0..u16_at(p, 4)? {
        at = name(p, at)?.1 + 4;
    }
    let records: usize = (6..=10).step_by(2).map(|o| u16_at(p, o).map(usize::from)).sum::<Result<_>>()?;
    let mut out = Vec::new();
    for _ in 0..records {
        let (owner, next) = name(p, at)?;
        let (kind, len) = (u16_at(p, next)?, u16_at(p, next + 8)? as usize);
        let data = next + 10;
        let rdata = p.get(data..data + len).ok_or("truncated record")?;
        at = data + len;
        // A name inside the record must end inside it.
        let inside = |(n, e): (String, usize)| if e <= at { Ok(n) } else { Err("name leaves its record") };
        out.extend(match (kind, len) {
            (12, _) => Some(Rec::Ptr { owner, target: inside(name(p, data)?)? }),
            (33, 7..) => Some(Rec::Srv { owner, target: inside(name(p, data + 6)?)?, port: u16_at(p, data + 4)? }),
            (1, 4) => Some(Rec::Addr { owner, ip: Ipv4Addr::from(<[u8; 4]>::try_from(rdata)?).into() }),
            (28, 16) => Some(Rec::Addr { owner, ip: Ipv6Addr::from(<[u8; 16]>::try_from(rdata)?).into() }),
            _ => None,
        });
    }
    Ok(out)
}

/// Joins what several answers said: each `_nvstream._tcp` instance with its SRV port and its target's addresses.
pub fn hosts(recs: &[Rec]) -> Vec<Host> {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let mut out: Vec<Host> = Vec::new();
    for r in recs {
        let Rec::Ptr { owner, target } = r else { continue };
        let Some(inst) = target.len().checked_sub(SERVICE.len() + 1).and_then(|n| target.get(..n).zip(target.get(n..))).and_then(|(i, tail)| tail.strip_prefix('.').filter(|t| same(t, SERVICE)).map(|_| i)).filter(|_| same(owner, SERVICE)) else { continue };
        if out.iter().any(|h| same(&h.name, inst)) {
            continue;
        }
        let Some(Rec::Srv { target: host, port, .. }) = recs.iter().find(|s| matches!(s, Rec::Srv { owner, .. } if same(owner, target))) else { continue };
        let mut addrs: Vec<IpAddr> = Vec::new();
        for a in recs {
            if let Rec::Addr { owner, ip } = a {
                if same(owner, host) && !addrs.contains(ip) && addrs.len() < MAX_ADDRS {
                    addrs.push(*ip);
                }
            }
        }
        out.push(Host { name: inst.into(), port: *port, addrs });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(n: &str) -> Vec<u8> {
        let mut v: Vec<u8> = n.split('.').flat_map(|l| [&[l.len() as u8][..], l.as_bytes()].concat()).collect();
        v.push(0);
        v
    }

    /// A response with the given (name bytes, type, rdata) records, all in the answer section.
    fn response(recs: &[(Vec<u8>, u16, Vec<u8>)]) -> Vec<u8> {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, recs.len() as u8, 0, 0, 0, 0];
        for (n, kind, data) in recs {
            p.extend_from_slice(n);
            p.extend_from_slice(&[(kind >> 8) as u8, *kind as u8, 0, 1, 0, 0, 0, 120, (data.len() >> 8) as u8, data.len() as u8]);
            p.extend_from_slice(data);
        }
        p
    }

    fn good() -> Vec<u8> {
        let mut srv = vec![0, 0, 0, 0, 0xa5, 0xd5]; // port 42453
        srv.extend(labels("my-pc.local"));
        response(&[
            (labels(SERVICE), 12, labels("My-PC._nvstream._tcp.local")),
            (labels("My-PC._nvstream._tcp.local"), 33, srv),
            (labels("My-PC._nvstream._tcp.local"), 16, vec![0]),
            (labels("my-pc.local"), 1, vec![192, 168, 1, 7]),
            (labels("my-pc.local"), 28, Ipv6Addr::LOCALHOST.octets().to_vec()),
        ])
    }

    #[test]
    fn a_good_answer_gives_one_host() {
        let h = hosts(&parse(&good()).unwrap());
        assert_eq!(h, [Host { name: "My-PC".into(), port: 0xa5d5, addrs: vec![Ipv4Addr::new(192, 168, 1, 7).into(), Ipv6Addr::LOCALHOST.into()] }]);
    }

    #[test]
    fn compressed_names_are_followed() {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 3, 0, 0, 0, 0];
        p.extend(labels(SERVICE)); // at 12
        let rec = |p: &mut Vec<u8>, kind: u8, data: &[u8]| {
            p.extend_from_slice(&[0, kind, 0, 1, 0, 0, 0, 1, 0, data.len() as u8]);
            p.extend_from_slice(data);
        };
        let instance = p.len() + 10; // the PTR data: "My-PC" then the service name by pointer
        rec(&mut p, 12, &[&[5][..], b"My-PC", &[0xc0, 12]].concat());
        p.extend_from_slice(&[0xc0, instance as u8]); // SRV owner: the instance, by pointer
        let target = p.len() + 10 + 6; // the SRV target: "pc" then the service name by pointer
        rec(&mut p, 33, &[&[0, 0, 0, 0, 0x1f, 0x90][..], &[2], b"pc", &[0xc0, 12]].concat());
        p.extend_from_slice(&[0xc0, target as u8]); // A owner: that target, by pointer
        rec(&mut p, 1, &[10, 0, 0, 9]);
        p[7] = 3;
        let h = hosts(&parse(&p).unwrap());
        assert_eq!(h, [Host { name: "My-PC".into(), port: 8080, addrs: vec![Ipv4Addr::new(10, 0, 0, 9).into()] }]);
    }

    #[test]
    fn names_with_control_characters_are_refused_and_duplicates_and_addresses_are_bounded() {
        let mut bad = good();
        let at = bad.windows(5).position(|w| w == b"My-PC").unwrap();
        bad[at] = 0x1b;
        assert!(parse(&bad).is_err());
        let mut recs = parse(&good()).unwrap();
        recs.extend((0..40).map(|i| Rec::Addr { owner: "my-pc.local".into(), ip: Ipv4Addr::new(10, 0, 0, i).into() }));
        let first = recs[0].clone();
        recs.extend((0..100).map(|_| first.clone()));
        let h = hosts(&recs);
        assert_eq!((h.len(), h[0].addrs.len()), (1, MAX_ADDRS));
        let upper = [Rec::Ptr { owner: SERVICE.into(), target: "X._NVSTREAM._TCP.LOCAL".into() }, Rec::Srv { owner: "x._nvstream._tcp.local".into(), target: "h".into(), port: 1 }];
        assert_eq!(hosts(&upper)[0].name, "X");
    }

    #[test]
    fn truncated_packets_are_errors_not_panics() {
        let g = good();
        for n in 0..g.len() {
            assert!(parse(&g[..n]).is_err(), "{n}");
        }
    }

    #[test]
    fn pointer_loops_and_forward_pointers_are_refused() {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        p.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 1, 2, 3, 4]); // owner points at itself
        assert!(parse(&p).is_err());
        p[12..14].copy_from_slice(&[0xc0, 40]);
        assert!(parse(&p).is_err());
        let mut q = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, b'a', 0xc0, 12]; // label then a pointer back to the label
        q.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 1, 0, 0]);
        assert!(parse(&q).is_err());
    }

    #[test]
    fn queries_and_other_services_give_no_hosts() {
        assert!(parse(&query()).is_err());
        let other = response(&[(labels("_http._tcp.local"), 12, labels("web._http._tcp.local")), (labels("web._http._tcp.local"), 33, [&[0u8, 0, 0, 0, 0, 80][..], &labels("w.local")].concat())]);
        assert!(hosts(&parse(&other).unwrap()).is_empty());
        let q = query();
        assert_eq!((&q[..12], &q[q.len() - 4..]), (&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0][..], &[0, 12, 0x80, 1][..]));
    }
}
