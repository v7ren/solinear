//! App list, SPEC.md section 7.
use crate::http::{common_query, Transport};
use crate::serverinfo::Reply;
use crate::Result;
use quick_xml::events::Event;
use rand::RngCore;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub id: u32,
    pub title: String,
    pub hdr: bool,
    /// Apollo only.
    pub uuid: Option<String>,
}

pub fn list(t: &mut dyn Transport, uniqueid: &str, rng: &mut impl RngCore) -> Result<Vec<App>> {
    let q = common_query(uniqueid, rng);
    parse(&t.get(true, &format!("/applist?{q}"))?)
}

/// SPEC.md section 8; over HTTPS.
pub fn asset_path(uniqueid: &str, id: u32, rng: &mut impl RngCore) -> String {
    format!("/appasset?{}&appid={id}&AssetType=2&AssetIdx=0", common_query(uniqueid, rng))
}

/// The host answers 200 with a default picture when it has none, but anything else must not reach a .png file.
pub fn check_png(body: &[u8]) -> Result<()> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") { Ok(()) } else { Err("the host's answer is not a PNG picture".into()) }
}

/// By decimal id, else by title (case-insensitive).
pub fn find<'a>(apps: &'a [App], query: &str) -> Option<&'a App> {
    let id = query.parse::<u32>().ok();
    apps.iter().find(|a| Some(a.id) == id).or_else(|| apps.iter().find(|a| a.title.eq_ignore_ascii_case(query)))
}

// Reply::parse keeps one value per element name, which loses a repeated <App>; walk the document here.
pub fn parse(xml: &[u8]) -> Result<Vec<App>> {
    Reply::parse_ok(xml)?;
    let mut r = quick_xml::Reader::from_reader(xml);
    let (mut apps, mut cur, mut field, mut closed) = (Vec::new(), None::<HashMap<String, String>>, String::new(), false);
    let mut buf = Vec::new();
    loop {
        match r.read_event_into(&mut buf)? {
            Event::Start(e) if e.name().as_ref() == b"App" => cur = Some(HashMap::new()),
            Event::Start(e) => field = String::from_utf8_lossy(e.name().as_ref()).into_owned(),
            Event::Text(t) => {
                if let Some(m) = &mut cur {
                    m.insert(field.clone(), t.unescape()?.trim().to_string());
                }
            }
            Event::End(e) => {
                field.clear();
                closed |= e.name().as_ref() == b"root";
                if e.name().as_ref() == b"App" {
                    let m = cur.take().unwrap_or_default();
                    // The reference client drops apps without a parsable ID.
                    if let Ok(id) = m.get("ID").map_or("", String::as_str).parse() {
                        apps.push(App {
                            id,
                            title: m.get("AppTitle").cloned().unwrap_or_default(),
                            hdr: m.get("IsHdrSupported").is_some_and(|v| v == "1"),
                            uuid: m.get("UUID").filter(|u| !u.is_empty()).cloned(),
                        });
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !closed {
        return Err("app list document is truncated".into());
    }
    Ok(apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_recorded_list_and_repeated_apps() {
        let apps = parse(include_bytes!("../tests/fixtures/apps/0.resp")).unwrap();
        assert_eq!(
            apps,
            [App { id: 881448767, title: "Desktop".into(), hdr: true, uuid: Some("6E2F1A7C-3B1D-4C2E-9F0A-5D6E7F809A1B".into()) }]
        );
        let two = br#"<root status_code="200"><App><AppTitle>A &amp; B</AppTitle><ID>1</ID></App><App><AppTitle>C</AppTitle><ID>x</ID></App><App><AppTitle>D</AppTitle><ID>3</ID><UUID></UUID></App></root>"#;
        let apps = parse(two).unwrap();
        assert_eq!(apps.iter().map(|a| (a.id, a.title.as_str(), a.hdr, a.uuid.is_some())).collect::<Vec<_>>(), [(1, "A & B", false, false), (3, "D", false, false)]);
        assert_eq!((find(&apps, "d").unwrap().id, find(&apps, "1").unwrap().id, find(&apps, "zz")), (3, 1, None));
        assert!(parse(br#"<root status_code="200"><App><ID>1</ID></App>"#).is_err());
    }

    #[test]
    fn asset_request_and_png_check() {
        let p = asset_path("ABCD", 77, &mut rand::rngs::OsRng);
        assert!(p.starts_with("/appasset?uniqueid=ABCD&uuid=") && p.ends_with("&appid=77&AssetType=2&AssetIdx=0"), "{p}");
        assert!(check_png(b"\x89PNG\r\n\x1a\nrest").is_ok());
        assert!(check_png(b"\x89PNG").is_err() && check_png(b"<root status_code=\"401\"/>").is_err() && check_png(b"").is_err());
    }
}
