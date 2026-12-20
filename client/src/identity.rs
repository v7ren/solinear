use crate::Result;
use rand::rngs::OsRng;
use rand::RngCore;
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use std::path::{Path, PathBuf};

#[derive(Clone)] // no Debug: holds the private key
pub struct Identity {
    pub key_pem: String,
    pub cert_pem: String,
    pub uniqueid: String,
}

/// `SOLCLIENT_HOME`, else `%APPDATA%\solclient` (macOS: `~/Library/Application Support/solclient`).
pub fn home() -> Result<PathBuf> {
    if let Some(h) = std::env::var_os("SOLCLIENT_HOME") {
        return Ok(h.into());
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(h).join("Library/Application Support/solclient"));
    }
    Ok(PathBuf::from(std::env::var_os("APPDATA").ok_or("neither SOLCLIENT_HOME nor APPDATA is set")?).join("solclient"))
}

// The host wants LF-only PEM, and a git checkout may have turned the files into CRLF.
fn read(dir: &Path, name: &str) -> Result<String> {
    Ok(std::fs::read_to_string(dir.join(name))?.replace("\r\n", "\n"))
}

impl Identity {
    pub fn load(dir: &Path) -> Result<Identity> {
        Ok(Identity {
            key_pem: read(dir, "client.key")?,
            cert_pem: read(dir, "client.pem")?,
            uniqueid: read(dir, "id")?.trim().to_string(),
        })
    }

    pub fn load_or_create(dir: &Path) -> Result<Identity> {
        if dir.join("client.key").exists() {
            return Self::load(dir);
        }
        let id = Self::create()?;
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("client.pem"), &id.cert_pem)?;
        std::fs::write(dir.join("id"), &id.uniqueid)?;
        std::fs::write(dir.join("client.key"), &id.key_pem)?; // last: its existence means the identity is complete
        Ok(id)
    }

    fn create() -> Result<Identity> {
        let key = rsa::RsaPrivateKey::new(&mut OsRng, 2048)?;
        let key_pem = key.to_pkcs8_pem(LineEnding::LF)?.to_string();
        let pair = rcgen::KeyPair::from_pem(&key_pem)?;

        let mut params = rcgen::CertificateParams::new(Vec::new())?;
        params.distinguished_name.push(rcgen::DnType::CommonName, "NVIDIA GameStream Client");
        let mut serial = [0u8; 8];
        OsRng.fill_bytes(&mut serial);
        serial[0] = (serial[0] & 0x7f) | 0x40; // positive, never zero
        params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2060, 1, 1); // the host ignores validity dates
        let cert_pem = params.self_signed(&pair)?.pem().replace("\r\n", "\n");

        let mut uid = [0u8; 8];
        OsRng.fill_bytes(&mut uid);
        Ok(Identity { key_pem, cert_pem, uniqueid: hex::encode_upper(uid) })
    }
}

// The host's unique id comes off the network; keep it from steering the file name.
fn host_file(dir: &Path, host_uniqueid: &str) -> Result<PathBuf> {
    if host_uniqueid.is_empty() || !host_uniqueid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("host unique id has odd characters".into());
    }
    Ok(dir.join("hosts").join(format!("{host_uniqueid}.pem")))
}

pub fn save_host_cert(dir: &Path, host_uniqueid: &str, pem: &[u8]) -> Result<()> {
    let f = host_file(dir, host_uniqueid)?;
    std::fs::create_dir_all(f.parent().unwrap())?;
    Ok(std::fs::write(f, pem)?)
}

pub fn load_host_cert(dir: &Path, host_uniqueid: &str) -> Result<Option<Vec<u8>>> {
    match std::fs::read(host_file(dir, host_uniqueid)?) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// The host name is typed by the user and becomes a file name.
fn mac_file(dir: &Path, host: &str) -> Result<PathBuf> {
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
        return Err(format!("{host:?}: the MAC is kept only for names and IPv4 addresses").into());
    }
    Ok(dir.join("hosts").join(format!("{}.mac", host.to_ascii_lowercase())))
}

/// The MAC `info` or `pair` saw for the host called `host` on the command line, for `solclient wake <host>`.
pub fn save_host_mac(dir: &Path, host: &str, mac: &[u8; 6]) -> Result<()> {
    let f = mac_file(dir, host)?;
    std::fs::create_dir_all(f.parent().unwrap())?;
    Ok(std::fs::write(f, mac)?)
}

pub fn load_host_mac(dir: &Path, host: &str) -> Result<Option<[u8; 6]>> {
    match std::fs::read(mac_file(dir, host)?) {
        Ok(b) => Ok(Some(b.try_into().map_err(|_| "the stored MAC is damaged")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_macs_are_kept_by_name() {
        let dir = std::env::temp_dir().join(format!("solclient-mac-test-{}", std::process::id()));
        assert_eq!(load_host_mac(&dir, "pc").unwrap(), None);
        save_host_mac(&dir, "PC", &[1, 2, 3, 4, 5, 6]).unwrap();
        assert_eq!(load_host_mac(&dir, "pc").unwrap(), Some([1, 2, 3, 4, 5, 6]));
        assert!(save_host_mac(&dir, "..\\x", &[1; 6]).is_err() && load_host_mac(&dir, "::1").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
