//! PIN pairing, SPEC.md section 6. SHA-256 only (hosts reporting appversion 7 or higher).
use crate::http::{common_query, Transport};
use crate::identity::Identity;
use crate::serverinfo::Reply;
use crate::Result;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use rand::RngCore;
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::RsaPrivateKey;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use sha2::{Digest, Sha256};
use x509_cert::der::{Decode, Encode};
use x509_cert::Certificate;

#[derive(Debug, PartialEq)]
pub enum PairError {
    /// The host's signature over its secret did not verify: possible man in the middle.
    BadHostSignature,
    /// The host's response hash did not match: the PIN typed on the host was not ours.
    WrongPin,
    /// One-time-password pairing: the host does not tell a wrong PIN from a wrong passphrase (SPEC 6.4: it answers phase 1 anyway).
    WrongOtp,
    /// The host refused the last phase (paired=0).
    Refused,
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PairError::BadHostSignature => "host signature check failed (possible man in the middle)",
            PairError::WrongPin => "wrong PIN",
            PairError::WrongOtp => "wrong one-time PIN or passphrase (or the PIN is not the one the host made)",
            PairError::Refused => "host refused the pairing",
        })
    }
}
impl std::error::Error for PairError {}

fn sha(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into()
}

fn ecb(key: &[u8], data: &[u8], encrypt: bool) -> Vec<u8> {
    let c = Aes128::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for b in out.as_chunks_mut::<16>().0 {
        let b = GenericArray::from_mut_slice(b);
        if encrypt { c.encrypt_block(b) } else { c.decrypt_block(b) }
    }
    out
}

fn cert_of_pem(pem_text: &[u8]) -> Result<Certificate> {
    Ok(Certificate::from_der(&CertificateDer::from_pem_slice(pem_text)?)?)
}

fn cert_signature(c: &Certificate) -> Vec<u8> {
    c.signature.raw_bytes().to_vec()
}

fn random16(rng: &mut impl RngCore) -> [u8; 16] {
    let mut b = [0u8; 16];
    rng.fill_bytes(&mut b);
    b
}

/// One /pair request; returns the hex field `field` of the reply, decoded.
fn step(t: &mut dyn Transport, id: &Identity, rng: &mut impl RngCore, tls: bool, params: &str, field: &str) -> Result<Vec<u8>> {
    let q = common_query(&id.uniqueid, rng);
    let body = t.get(tls, &format!("/pair?{q}&devicename=solclient&updateState=1&{params}"))?;
    let r = Reply::parse_ok(&body)?;
    if r.fields.get("paired").map(String::as_str) != Some("1") {
        return Err(PairError::Refused.into());
    }
    Ok(hex::decode(r.fields.get(field).map(String::as_str).unwrap_or(""))?)
}

/// SPEC 6.4: uppercase hex of SHA-256 over the PIN text, the salt as sent (uppercase hex text) and the passphrase.
pub fn otp_digest(pin: &str, hex_salt: &str, passphrase: &str) -> String {
    hex::encode_upper(sha(&[pin.as_bytes(), hex_salt.as_bytes(), passphrase.as_bytes()]))
}

/// Pairs with the host behind `t`; returns the host certificate (PEM) for the caller to keep.
pub fn pair(t: &mut dyn Transport, id: &Identity, pin: &str, rng: &mut impl RngCore) -> Result<Vec<u8>> {
    pair_with(t, id, pin, None, rng)
}

/// Pairs with the PIN and passphrase of a one-time password the host's administrator made (no person types anything on the host).
pub fn pair_otp(t: &mut dyn Transport, id: &Identity, pin: &str, passphrase: &str, rng: &mut impl RngCore) -> Result<Vec<u8>> {
    pair_with(t, id, pin, Some(passphrase), rng).map_err(|e| if e.downcast_ref::<PairError>() == Some(&PairError::WrongPin) { PairError::WrongOtp.into() } else { e })
}

fn pair_with(t: &mut dyn Transport, id: &Identity, pin: &str, otp: Option<&str>, rng: &mut impl RngCore) -> Result<Vec<u8>> {
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("PIN must be four digits".into());
    }
    let client_key = RsaPrivateKey::from_pkcs8_pem(&id.key_pem)?;
    let client_sig = cert_signature(&cert_of_pem(id.cert_pem.as_bytes())?);

    // Phase 1: blocks until a person types the PIN on the host.
    let salt = random16(rng);
    let hex_salt = hex::encode_upper(salt);
    let hex_cert = hex::encode_upper(id.cert_pem.as_bytes());
    let otpauth = otp.map_or(String::new(), |p| format!("&otpauth={}", otp_digest(pin, &hex_salt, p)));
    let host_pem = step(t, id, rng, false, &format!("phrase=getservercert&salt={hex_salt}&clientcert={hex_cert}{otpauth}"), "plaincert")?;
    if host_pem.is_empty() {
        return Err("host says another pairing is in progress".into());
    }
    let host_cert = cert_of_pem(&host_pem)?;
    let host_sig = cert_signature(&host_cert);
    let key = &sha(&[&salt, pin.as_bytes()])[..16];

    // Phase 2
    let challenge = random16(rng);
    let enc = hex::encode_upper(ecb(key, &challenge, true));
    let resp = ecb(key, &step(t, id, rng, false, &format!("phrase=clientchallenge&clientchallenge={enc}"), "challengeresponse")?, false);
    if resp.len() != 48 {
        return Err("challenge response has the wrong length".into());
    }
    let (resp_hash, server_challenge) = resp.split_at(32);

    // Phase 3
    let client_secret = random16(rng);
    let h = sha(&[server_challenge, &client_sig, &client_secret]);
    let enc = hex::encode_upper(ecb(key, &h, true));
    let ps = step(t, id, rng, false, &format!("phrase=serverchallengeresp&serverchallengeresp={enc}"), "pairingsecret")?;
    if ps.len() <= 16 {
        return Err("pairing secret is too short".into());
    }
    let (server_secret, sig) = ps.split_at(16);
    let spki = host_cert.tbs_certificate.subject_public_key_info.to_der()?;
    let host_pub = rsa::RsaPublicKey::try_from(rsa::pkcs8::SubjectPublicKeyInfoRef::try_from(spki.as_slice())?)?;
    let sig = Signature::try_from(sig).map_err(|_| PairError::BadHostSignature)?;
    VerifyingKey::<Sha256>::new(host_pub).verify(server_secret, &sig).map_err(|_| PairError::BadHostSignature)?;
    if sha(&[&challenge, &host_sig, server_secret]) != resp_hash {
        return Err(PairError::WrongPin.into());
    }

    // Phase 4
    let mut secret_and_sig = client_secret.to_vec();
    secret_and_sig.extend(SigningKey::<Sha256>::new(client_key).sign(&client_secret).to_vec());
    step(t, id, rng, false, &format!("phrase=clientpairingsecret&clientpairingsecret={}", hex::encode_upper(secret_and_sig)), "")?;

    // Confirmation over HTTPS with the pinned certificate.
    t.pin_host_cert(&host_pem)?;
    step(t, id, rng, true, "phrase=pairchallenge", "")?;
    Ok(host_pem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_otp_digest_is_upper_hex_sha256_of_pin_salt_passphrase_in_that_order() {
        // sha256("1234" + "00112233445566778899AABBCCDDEEFF" + "open sesame"), computed with Python's hashlib
        assert_eq!(otp_digest("1234", "00112233445566778899AABBCCDDEEFF", "open sesame"), "4ED04862697CAB3E21646595EBA9CE0B8E5F8C5F07F5693810577AC95FB8D676");
        assert_ne!(otp_digest("1234", "AA", "x"), otp_digest("1234", "aa", "x"), "the salt is hashed as the case it is sent in");
        assert_ne!(otp_digest("1234", "AA", "x"), otp_digest("1234", "x", "AA"));
    }
}
