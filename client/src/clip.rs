//! Clipboard text sync with an Apollo host (SPEC section 11, `play --clipboard`). Text only, never logged: errors and messages carry lengths.
//! The decisions are plain code over two small traits, so the tests use fakes and never touch the real Windows clipboard.
use crate::http::{common_query, Transport};
use crate::Result;

/// Largest text sent or accepted, bytes of UTF-8 (the host sets no limit that SPEC states; this keeps one request small).
pub const MAX_BYTES: usize = 1 << 20;
const SET: u32 = 0x0001_0000;
const READ: u32 = 0x0002_0000;
const VIEW_OR_LAUNCH: u32 = 0x0600_0000;
const PATH: &str = "/actions/clipboard?type=text";

/// (may push, may pull) from the permission mask of serverinfo over HTTPS (SPEC 11: view or launch, plus set or read).
pub fn allowed(permission: u32) -> (bool, bool) {
    let base = permission & VIEW_OR_LAUNCH != 0;
    (base && permission & SET != 0, base && permission & READ != 0)
}

/// What the local clipboard holds, as text.
pub enum Text {
    /// No text, or text its owner marked private (`private`).
    None,
    /// Text over `MAX_BYTES` (its length in UTF-16 units; it was not copied).
    Big(usize),
    Some(String),
}

/// Microsoft's "Cloud Clipboard and Clipboard History Formats": a program (a password manager) asks that its clipboard text is not monitored,
/// uploaded or kept by giving ExcludeClipboardContentFromMonitorProcessing, or a DWORD 0 for CanUploadToCloudClipboard or CanIncludeInClipboardHistory.
pub fn private(exclude_present: bool, can_upload: Option<u32>, can_history: Option<u32>) -> bool {
    exclude_present || can_upload == Some(0) || can_history == Some(0)
}

pub trait Local {
    /// GetClipboardSequenceNumber: changes whenever any program changes the clipboard.
    fn seq(&self) -> u32;
    /// Err: the clipboard could not be opened (busy), retried at the next focus.
    fn text(&mut self) -> Result<Text>;
    fn set(&mut self, text: &str) -> Result<()>;
}

pub trait Remote {
    fn push(&mut self, text: &str) -> Result<()>;
    fn pull(&mut self) -> Result<String>;
}

#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Push,
    Pull,
}

/// What we know of the last sync: the local sequence number we have accounted for, the last text the host and we agree on, and the
/// length of a host text refused as too big (not reported again).
#[derive(Default)]
pub struct State {
    seq: Option<u32>,
    known: Option<String>,
    refused: Option<usize>,
}

/// Gained focus: push when the local clipboard changed since we last accounted for it. Lost focus: pull, but only when the local
/// clipboard is exactly what we last accounted for (what the user put there meanwhile wins and is pushed at the next focus; a failed
/// push leaves the sequence number unaccounted, so old host text never replaces unsent local text).
pub fn plan(st: &State, gained: bool, seq: u32, can_push: bool, can_pull: bool) -> Act {
    match (gained, st.seq) {
        (true, s) if can_push && s != Some(seq) => Act::Push,
        (false, s) if can_pull && s == Some(seq) => Act::Pull,
        _ => Act::Nothing,
    }
}

fn cut_nul(s: &str) -> &str {
    s.split('\0').next().unwrap_or("")
}

pub struct ClipSync {
    st: State,
    can_push: bool,
    can_pull: bool,
    /// Failed calls; the first one is printed, the rest only counted.
    pub fails: u32,
}

impl ClipSync {
    /// Err with the one line to print when the host allows neither direction.
    pub fn new(permission: u32) -> std::result::Result<ClipSync, &'static str> {
        match allowed(permission) {
            (false, false) => Err("clipboard sync is off: the host did not give this client the clipboard permission"),
            (can_push, can_pull) => Ok(ClipSync { st: State::default(), can_push, can_pull, fails: 0 }),
        }
    }

    /// The window gained (`gained`) or lost the focus. Never fails: a failure is counted (and printed the first time, without any text).
    pub fn focus(&mut self, gained: bool, local: &mut dyn Local, remote: &mut dyn Remote) {
        let seq = local.seq();
        let act = plan(&self.st, gained, seq, self.can_push, self.can_pull);
        let done = match act {
            Act::Nothing if gained && !self.can_push && self.st.seq != Some(seq) => self.baseline(seq, remote),
            Act::Nothing => Ok(()),
            Act::Push => self.push(seq, local, remote),
            Act::Pull => self.pull(local, remote),
        };
        // A text from before this stretch of focus must not hide a later copy of the same text.
        if !gained && (act != Act::Pull || done.is_err()) {
            self.st.known = None;
        }
        if let Err(e) = done {
            self.fails += 1;
            if self.fails == 1 {
                eprintln!("clipboard sync failed: {e} (further failures are only counted)");
            }
        }
    }

    /// Nothing of ours goes to the host: remember what the host has now, so the focus-out only takes text that changed meanwhile.
    /// If the host cannot be asked the sequence number stays unaccounted, so the focus-out does not pull.
    fn baseline(&mut self, seq: u32, remote: &mut dyn Remote) -> Result<()> {
        let got = remote.pull()?;
        self.st.known = Some(cut_nul(&got).into());
        self.st.seq = Some(seq);
        Ok(())
    }

    fn push(&mut self, seq: u32, local: &mut dyn Local, remote: &mut dyn Remote) -> Result<()> {
        let text = match local.text()? {
            Text::Some(t) if t.is_empty() => Text::None,
            t => t,
        };
        let text = match text {
            Text::Some(t) if t.len() <= MAX_BYTES => t,
            other => {
                let big = match other {
                    Text::Some(t) => Some(t.len()),
                    Text::Big(n) => Some(n),
                    Text::None => None,
                };
                let base = if self.can_pull {
                    self.baseline(seq, remote)
                } else {
                    self.st.seq = Some(seq);
                    Ok(())
                };
                return match big {
                    // not again until the clipboard changes
                    Some(n) => base.and(Err(format!("the local clipboard text is {n} bytes, over the {MAX_BYTES} limit: not sent").into())),
                    None => base,
                };
            }
        };
        if self.st.known.as_deref() != Some(&text) {
            remote.push(&text)?;
            self.st.known = Some(text);
        }
        self.st.seq = Some(seq);
        Ok(())
    }

    fn pull(&mut self, local: &mut dyn Local, remote: &mut dyn Remote) -> Result<()> {
        let got = remote.pull()?;
        let text = cut_nul(&got);
        if text.is_empty() || self.st.known.as_deref() == Some(text) {
            return Ok(());
        }
        if text.len() > MAX_BYTES {
            if self.st.refused == Some(text.len()) {
                return Ok(());
            }
            self.st.refused = Some(text.len());
            return Err(format!("the host clipboard text is {} bytes, over the {MAX_BYTES} limit: not taken", text.len()).into());
        }
        local.set(text)?;
        self.st.known = Some(text.into());
        self.st.seq = Some(local.seq()); // our own change: not pushed back
        Ok(())
    }
}

/// The host's clipboard over HTTPS.
pub struct HostClip<'a> {
    pub net: &'a mut dyn Transport,
    pub uniqueid: &'a str,
}

impl HostClip<'_> {
    fn path(&self) -> String {
        format!("{PATH}&{}", common_query(self.uniqueid, &mut rand::thread_rng()))
    }
}

impl Remote for HostClip<'_> {
    fn push(&mut self, text: &str) -> Result<()> {
        let path = self.path();
        self.net.post(true, &path, text.as_bytes()).map(drop)
    }

    fn pull(&mut self) -> Result<String> {
        let path = self.path();
        String::from_utf8(self.net.get(true, &path)?).map_err(|_| "the host clipboard text is not UTF-8".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Clip {
        seq: u32,
        text: Option<String>,
        busy: bool,
    }
    impl Local for Clip {
        fn seq(&self) -> u32 {
            self.seq
        }
        fn text(&mut self) -> Result<Text> {
            match (&self.text, self.busy) {
                (_, true) => Err("busy".into()),
                (Some(t), _) if t.len() > MAX_BYTES => Ok(Text::Big(t.len())),
                (Some(t), _) => Ok(Text::Some(t.clone())),
                _ => Ok(Text::None),
            }
        }
        fn set(&mut self, t: &str) -> Result<()> {
            self.text = Some(t.into());
            self.seq += 1;
            Ok(())
        }
    }
    #[derive(Default)]
    struct Host {
        text: String,
        pushes: u32,
        pulls: u32,
        down: bool,
    }
    impl Remote for Host {
        fn push(&mut self, t: &str) -> Result<()> {
            self.pushes += 1;
            if self.down {
                return Err("host down".into());
            }
            self.text = t.into();
            Ok(())
        }
        fn pull(&mut self) -> Result<String> {
            self.pulls += 1;
            if self.down {
                return Err("host down".into());
            }
            Ok(self.text.clone())
        }
    }
    fn clip(text: &str) -> Clip {
        Clip { seq: 5, text: Some(text.into()), busy: false }
    }
    const BOTH: u32 = 0x0200_0000 | SET | READ;

    #[test]
    fn permission_bits() {
        assert_eq!(allowed(BOTH), (true, true));
        assert_eq!(allowed(0x0400_0000 | SET), (true, false));
        assert_eq!(allowed(0x0200_0000 | READ), (false, true));
        assert_eq!(allowed(SET | READ), (false, false), "view or launch is needed too");
        assert_eq!(allowed(0x0300_0000), (false, false));
        assert!(ClipSync::new(0x0300_0000).is_err());
    }

    #[test]
    fn a_changed_clipboard_is_pushed_once_at_focus_in() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("abc"), Host::default());
        s.focus(true, &mut c, &mut h);
        assert_eq!((h.pushes, h.text.as_str()), (1, "abc"));
        s.focus(true, &mut c, &mut h);
        assert_eq!(h.pushes, 1, "no change, no call");
        c.seq += 1; // copied again, same text
        s.focus(true, &mut c, &mut h);
        assert_eq!(h.pushes, 1, "same text as the host has: no call");
        c.text = Some("new".into());
        c.seq += 1;
        s.focus(true, &mut c, &mut h);
        assert_eq!((h.pushes, h.text.as_str()), (2, "new"));
    }

    #[test]
    fn the_host_text_is_taken_at_focus_out_only_when_it_changed_and_is_not_pushed_back() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("mine"), Host::default());
        s.focus(true, &mut c, &mut h);
        h.text = "from host".into();
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.text.as_deref(), Some("from host"));
        let (pushes, seq) = (h.pushes, c.seq);
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.seq, seq, "the host text did not change: the clipboard is not set again");
        s.focus(true, &mut c, &mut h);
        assert_eq!(h.pushes, pushes, "echo: the text we just pulled is not pushed");
    }

    #[test]
    fn a_local_change_made_while_away_wins_over_the_host_text() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("a"), Host::default());
        s.focus(true, &mut c, &mut h);
        c.text = Some("typed in the stream window's neighbour".into());
        c.seq += 1;
        h.text = "host".into();
        s.focus(false, &mut c, &mut h);
        assert_eq!((h.pulls, c.text.as_deref()), (0, Some("typed in the stream window's neighbour")));
    }

    #[test]
    fn oversize_empty_and_no_text_are_refused_quietly_or_counted() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip(&"x".repeat(MAX_BYTES + 1)), Host::default());
        s.focus(true, &mut c, &mut h);
        assert_eq!((h.pushes, s.fails), (0, 1));
        s.focus(true, &mut c, &mut h);
        assert_eq!(s.fails, 1, "not tried again until the clipboard changes");
        c.text = None; // an image, say
        c.seq += 1;
        s.focus(true, &mut c, &mut h);
        assert_eq!((h.pushes, s.fails), (0, 1));
        h.text = "y".repeat(MAX_BYTES + 1);
        s.focus(false, &mut c, &mut h);
        assert_eq!((c.text.clone(), s.fails), (None, 2), "an oversize host text is not taken");
        s.focus(true, &mut c, &mut h);
        s.focus(false, &mut c, &mut h);
        assert_eq!(s.fails, 2, "the same refused host text is not reported again");
        h.text = "y".repeat(MAX_BYTES + 2);
        s.focus(false, &mut c, &mut h);
        assert_eq!(s.fails, 3);
        assert_eq!(MAX_BYTES, 1_048_576);
    }

    #[test]
    fn failures_are_counted_never_fatal_and_retried_at_the_next_focus() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("abc"), Host { down: true, ..Default::default() });
        s.focus(true, &mut c, &mut h);
        h.text = "old host text".into();
        h.down = false;
        s.focus(false, &mut c, &mut h);
        assert_eq!((s.fails, h.pulls, c.text.as_deref()), (1, 0, Some("abc")), "a failed push: old host text must not replace unsent local text");
        s.focus(true, &mut c, &mut h);
        assert_eq!((s.fails, h.text.as_str()), (1, "abc"), "retried at the next focus");
        h.down = true;
        s.focus(false, &mut c, &mut h);
        assert_eq!(s.fails, 2);
    }

    #[test]
    fn pull_only_takes_what_changed_on_the_host_not_what_was_there() {
        let mut s = ClipSync::new(0x0200_0000 | READ).unwrap();
        let (mut c, mut h) = (clip("mine"), Host { text: "old".into(), ..Default::default() });
        s.focus(true, &mut c, &mut h);
        s.focus(false, &mut c, &mut h);
        assert_eq!((h.pushes, c.text.as_deref()), (0, Some("mine")), "the old host text is the baseline");
        s.focus(true, &mut c, &mut h);
        h.text = "new".into();
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.text.as_deref(), Some("new"));
        // the host is down at focus-in: no baseline, so no pull at focus-out
        let mut s = ClipSync::new(0x0200_0000 | READ).unwrap();
        let (mut c, mut h) = (clip("mine"), Host { text: "old".into(), down: true, ..Default::default() });
        s.focus(true, &mut c, &mut h);
        h.down = false;
        s.focus(false, &mut c, &mut h);
        assert_eq!((h.pulls, c.text.as_deref()), (1, Some("mine")));
    }

    #[test]
    fn an_image_on_the_clipboard_is_not_replaced_by_old_host_text() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("x"), Host { text: "old".into(), ..Default::default() });
        c.text = None;
        s.focus(true, &mut c, &mut h);
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.text, None);
        h.text = "changed".into();
        s.focus(true, &mut c, &mut h);
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.text.as_deref(), Some("changed"), "text that changed during the stream is taken");
    }

    #[test]
    fn a_stale_known_text_does_not_stop_a_push() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("abc"), Host::default());
        s.focus(true, &mut c, &mut h);
        h.down = true;
        s.focus(false, &mut c, &mut h); // failed pull: what we knew is dropped
        h.down = false;
        h.text = "other".into();
        c.seq += 1; // the user copies "abc" again
        s.focus(true, &mut c, &mut h);
        assert_eq!((h.pushes, h.text.as_str()), (2, "abc"));
    }

    #[test]
    fn a_busy_clipboard_is_an_error_retried_and_nul_cuts_host_text() {
        let (mut s, mut c, mut h) = (ClipSync::new(BOTH).unwrap(), clip("abc"), Host::default());
        c.busy = true;
        s.focus(true, &mut c, &mut h);
        assert_eq!((s.fails, h.pushes), (1, 0));
        c.busy = false;
        s.focus(true, &mut c, &mut h);
        assert_eq!(h.pushes, 1);
        h.text = "host\0junk".into();
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.text.as_deref(), Some("host"));
        s.focus(false, &mut c, &mut h);
        assert_eq!(c.seq, 6, "cut text compares equal: not set again");
    }

    #[test]
    fn private_clipboard_formats() {
        assert!(!private(false, None, None));
        assert!(private(true, None, None) && private(false, Some(0), None) && private(false, None, Some(0)));
        assert!(!private(false, Some(1), Some(1)));
    }

    #[test]
    fn one_direction_only() {
        let mut s = ClipSync::new(0x0200_0000 | SET).unwrap();
        let (mut c, mut h) = (clip("abc"), Host { text: "host".into(), ..Default::default() });
        s.focus(true, &mut c, &mut h);
        s.focus(false, &mut c, &mut h);
        assert_eq!((h.pushes, h.pulls, c.text.as_deref()), (1, 0, Some("abc")));
    }

    #[test]
    fn the_host_calls_are_the_spec_ones() {
        struct Log(Vec<String>);
        impl Transport for Log {
            fn get(&mut self, tls: bool, p: &str) -> Result<Vec<u8>> {
                self.0.push(format!("GET {tls} {p}"));
                Ok("héllo".into())
            }
            fn post(&mut self, tls: bool, p: &str, b: &[u8]) -> Result<Vec<u8>> {
                self.0.push(format!("POST {tls} {p} {}", b.len()));
                Ok(Vec::new())
            }
            fn pin_host_cert(&mut self, _: &[u8]) -> Result<()> {
                Ok(())
            }
        }
        let mut t = Log(Vec::new());
        let mut h = HostClip { net: &mut t, uniqueid: "ABCD" };
        assert_eq!(h.pull().unwrap(), "héllo");
        h.push("hé").unwrap();
        assert!(t.0[0].starts_with("GET true /actions/clipboard?type=text&uniqueid=ABCD&uuid="), "{:?}", t.0);
        assert!(t.0[1].starts_with("POST true /actions/clipboard?type=text&uniqueid=ABCD&uuid=") && t.0[1].ends_with(" 3"), "{:?}", t.0);
    }
}
