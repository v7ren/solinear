//! This PC's activity log: one JSON line per event (who streamed, guests let in or refused, files and links
//! received, peeks, AI/agent commands, wakes) in `activity.jsonl` in the app's data folder. Local only; the owner's
//! devices read it through `GET /activity` (agent.rs). Capped by lines, oldest dropped first.
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

pub const MAX_LINES: usize = 2000;
/// When over MAX_LINES the file is cut back to this many, so the rewrite happens once per 500 events.
const KEEP: usize = 1500;
/// Entries are cut to this many characters per text field: 2000 lines stay well under 1 MB.
const FIELD: usize = 120;

/// The file's path and line count, set on first use so an append doesn't have to read the file.
static LOCK: Mutex<Option<(std::path::PathBuf, usize)>> = Mutex::new(None);

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Record an event here. `kind`: stream_start, stream_end, guest_allow, guest_deny, guest_end, file, link, peek, agent, ai, wake.
pub fn log(kind: &str, who: &str, detail: &str) {
    let _ = append(&crate::store::data_dir().join("activity.jsonl"), now_ms(), kind, who, detail);
}

/// Entries newer than `since` (unix ms), newest first, at most `limit`.
pub fn recent(since: u64, limit: usize) -> Value {
    let mut v = read(&crate::store::data_dir().join("activity.jsonl"), since);
    v.reverse();
    v.truncate(limit);
    Value::Array(v)
}

fn cut(s: &str) -> String {
    s.chars().take(FIELD).collect()
}

fn append(path: &Path, t: u64, kind: &str, who: &str, detail: &str) -> std::io::Result<()> {
    let mut g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_ref().is_none_or(|(p, _)| p != path) {
        *g = Some((path.to_path_buf(), std::fs::read_to_string(path).map_or(0, |t| t.lines().count())));
    }
    let count = &mut g.as_mut().unwrap().1;
    let line = json!({"t": t, "kind": kind, "who": cut(who), "detail": cut(detail)}).to_string();
    if *count >= MAX_LINES {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let mut kept = lines[lines.len().saturating_sub(KEEP - 1)..].join("\n");
        kept.push('\n');
        kept.push_str(&line);
        kept.push('\n');
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, kept)?;
        std::fs::rename(&tmp, path)?; // atomic: a crash never leaves a half-written log
        *count = KEEP;
        return Ok(());
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    writeln!(std::fs::OpenOptions::new().create(true).append(true).open(path)?, "{line}")?;
    *count += 1;
    Ok(())
}

fn read(path: &Path, since: u64) -> Vec<Value> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::read_to_string(path).unwrap_or_default().lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["t"].as_u64().unwrap_or(0) > since).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_by_trimming_the_oldest_and_filters_by_time() {
        let p = std::env::temp_dir().join(format!("solinear-test-{}.jsonl", uuid::Uuid::new_v4()));
        for i in 1..=(MAX_LINES as u64 + 5) {
            append(&p, i, "peek", "Pixel", &"x".repeat(500)).unwrap();
        }
        let all = read(&p, 0);
        assert!(all.len() <= MAX_LINES && all.len() >= KEEP);
        assert_eq!(all.last().unwrap()["t"], MAX_LINES as u64 + 5); // newest kept
        assert!(all[0]["t"].as_u64().unwrap() > 1); // oldest dropped
        assert_eq!(all[0]["detail"].as_str().unwrap().len(), FIELD);
        assert!(std::fs::metadata(&p).unwrap().len() < 1 << 20);
        assert_eq!(read(&p, MAX_LINES as u64 + 4).len(), 1);
        assert!(!p.with_extension("jsonl.tmp").exists());
        std::fs::remove_file(&p).unwrap();
    }
}
