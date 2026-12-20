mod common;
use common::*;
use rand::SeedableRng;
use solclient::identity::Identity;
use solclient::pair::{pair, PairError};

fn run(replay: &mut Replay) -> solclient::Result<Vec<u8>> {
    let id = Identity::load(&fixtures()).unwrap();
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(SEED);
    pair(replay, &id, PIN, &mut rng)
}

fn recorded() -> Replay {
    Replay { exchanges: read_exchanges(&fixtures()), next: 0, pinned: None }
}

#[test]
fn replayed_pairing_succeeds_and_requests_match_byte_for_byte() {
    let mut r = recorded();
    assert_eq!(r.exchanges.len(), 5);
    let cert = run(&mut r).unwrap();
    assert_eq!(r.next, 5);
    assert_eq!(r.pinned.as_deref(), Some(&cert[..]));
    assert_eq!(r.pinned.as_deref(), Some(&std::fs::read(fixtures().join("host.pem")).unwrap()[..]));
    assert_eq!(String::from_utf8(cert).unwrap().replace("\r\n", "\n"), std::fs::read_to_string(fixtures().join("host.pem")).unwrap().replace("\r\n", "\n"));
}

#[test]
fn corrupted_challenge_response_is_a_wrong_pin() {
    let mut r = recorded();
    // The reply to phase 2 is AES-ECB: damaging its first block spoils the response hash and leaves the
    // server challenge, so every request after it is unchanged and only the final PIN check can notice.
    let body = std::str::from_utf8(&r.exchanges[1].2).unwrap().to_string();
    let at = body.find("<challengeresponse>").unwrap() + "<challengeresponse>".len();
    let flipped = if &body[at..at + 1] == "0" { "1" } else { "0" };
    r.exchanges[1].2 = format!("{}{}{}", &body[..at], flipped, &body[at + 1..]).into_bytes();
    let e = run(&mut r).unwrap_err();
    assert_eq!(e.downcast_ref::<PairError>(), Some(&PairError::WrongPin));
}

#[test]
fn corrupted_host_signature_is_rejected() {
    let mut r = recorded();
    // Phase 3 reply: pairingsecret = 16-byte secret + RSA signature; flip a hex digit inside the signature.
    let body = std::str::from_utf8(&r.exchanges[2].2).unwrap().to_string();
    let at = body.find("<pairingsecret>").unwrap() + "<pairingsecret>".len() + 64;
    let flipped = if &body[at..at + 1] == "0" { "1" } else { "0" };
    r.exchanges[2].2 = format!("{}{}{}", &body[..at], flipped, &body[at + 1..]).into_bytes();
    let e = run(&mut r).unwrap_err();
    assert_eq!(e.downcast_ref::<PairError>(), Some(&PairError::BadHostSignature));
}
