//! One-time-password pairing (SPEC 6.4) against the PIN pairing recording: the host derives the same AES key from the OTP as from a typed PIN, so
//! only phase 1 differs, by the extra otpauth parameter. No new recording: this wrapper checks that parameter and hands the request on without it.
mod common;
use common::*;
use rand::SeedableRng;
use solclient::http::Transport;
use solclient::identity::Identity;
use solclient::pair::{otp_digest, pair_otp, PairError};
use solclient::Result;

const PASS: &str = "correct horse";

struct Otp {
    inner: Replay,
    seen: Vec<String>,
}

impl Transport for Otp {
    fn get(&mut self, tls: bool, path: &str) -> Result<Vec<u8>> {
        match path.split_once("&otpauth=") {
            Some((rest, digest)) => {
                self.seen.push(digest.into());
                let salt = rest.split("&salt=").nth(1).unwrap().split('&').next().unwrap();
                assert_eq!(digest, otp_digest(PIN, salt, PASS), "the digest sent is SPEC's");
                self.inner.get(tls, rest)
            }
            None => self.inner.get(tls, path),
        }
    }
    fn pin_host_cert(&mut self, pem: &[u8]) -> Result<()> {
        self.inner.pin_host_cert(pem)
    }
}

fn run(t: &mut Otp) -> Result<Vec<u8>> {
    let id = Identity::load(&fixtures()).unwrap();
    pair_otp(t, &id, PIN, PASS, &mut rand_chacha::ChaCha8Rng::seed_from_u64(SEED))
}

fn recorded() -> Otp {
    Otp { inner: Replay { exchanges: read_exchanges(&fixtures()), next: 0, pinned: None }, seen: Vec::new() }
}

#[test]
fn otp_pairing_adds_only_the_digest_to_phase_one() {
    let mut t = recorded();
    run(&mut t).unwrap();
    assert_eq!((t.seen.len(), t.inner.next), (1, 5), "the digest is in phase 1 only");
    assert!(t.seen[0].len() == 64 && t.seen[0].bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')), "uppercase hex");
}

#[test]
fn a_wrong_otp_is_reported_as_a_wrong_pin_or_passphrase() {
    // The host answers phase 1 anyway and the check fails at phase 3: spoil the phase 2 answer as pair_replay does.
    let mut t = recorded();
    let body = std::str::from_utf8(&t.inner.exchanges[1].2).unwrap().to_string();
    let at = body.find("<challengeresponse>").unwrap() + "<challengeresponse>".len();
    let flipped = if &body[at..at + 1] == "0" { "1" } else { "0" };
    t.inner.exchanges[1].2 = format!("{}{}{}", &body[..at], flipped, &body[at + 1..]).into_bytes();
    let e = run(&mut t).unwrap_err();
    assert_eq!(e.downcast_ref::<PairError>(), Some(&PairError::WrongOtp));
    assert!(e.to_string().contains("passphrase"));
}

#[test]
fn an_expired_otp_is_the_hosts_503() {
    let mut t = recorded();
    t.inner.exchanges[0].2 = br#"<root status_code="503" status_message="OTP auth not available."/>"#.to_vec();
    let e = run(&mut t).unwrap_err().to_string();
    assert!(e.contains("503") && e.contains("OTP auth not available"), "{e}");
}
