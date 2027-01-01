use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

const PURPOSE: &[u8] = b"com.livewall.steam-login.1";
const FILE_MODE: u32 = 0o600;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLogin {
    pub account_name: String,
    pub refresh_token: String,
}

impl std::fmt::Debug for SavedLogin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        return formatter
            .debug_struct("SavedLogin")
            .field("account_name", &self.account_name)
            .field("refresh_token", &"<redacted>")
            .finish();
    }
}

fn host_id() -> Result<[u8; 16]> {
    let mut id = [0_u8; 16];
    let wait = libc::timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };
    if unsafe { libc::gethostuuid(id.as_mut_ptr(), &raw const wait) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    return Ok(id);
}

fn key(host: &[u8; 16]) -> Result<LessSafeKey> {
    let mut context = Context::new(&SHA256);
    context.update(PURPOSE);
    context.update(host);
    context.update(&unsafe { libc::getuid() }.to_le_bytes());
    let key = UnboundKey::new(&CHACHA20_POLY1305, context.finish().as_ref())
        .map_err(|_| Error::SavedLogin("cannot make the key"))?;
    return Ok(LessSafeKey::new(key));
}

fn seal(login: &SavedLogin, host: &[u8; 16]) -> Result<Vec<u8>> {
    let mut nonce = [0_u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Error::SavedLogin("no random data"))?;
    let mut data = serde_json::to_vec(login)?;
    key(host)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(PURPOSE),
            &mut data,
        )
        .map_err(|_| Error::SavedLogin("cannot encrypt"))?;
    return Ok([nonce.as_slice(), &data].concat());
}

fn open(bytes: &[u8], host: &[u8; 16]) -> Result<SavedLogin> {
    let (nonce, data) = bytes
        .split_first_chunk::<NONCE_LEN>()
        .ok_or(Error::SavedLogin("the file is damaged"))?;
    let mut data = data.to_vec();
    let plain = key(host)?
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::from(PURPOSE),
            &mut data,
        )
        .map_err(|_| Error::SavedLogin("the file is damaged or from another Mac"))?;
    return Ok(serde_json::from_slice(plain)?);
}

pub fn save(path: &Path, login: &SavedLogin) -> Result<()> {
    let data = seal(login, &host_id()?)?;
    let staging = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(FILE_MODE)
        .open(&staging)?;
    file.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
    file.write_all(&data)?;
    file.sync_all()?;
    fs::rename(&staging, path)?;
    return Ok(());
}

pub fn load(path: &Path) -> Result<Option<SavedLogin>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    return open(&bytes, &host_id()?).map(Some);
}

pub fn remove(path: &Path) -> Result<bool> {
    return match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> SavedLogin {
        return SavedLogin {
            account_name: "someone".to_string(),
            refresh_token: "super-secret-token".to_string(),
        };
    }

    #[test]
    fn saved_login_debug_hides_the_token() {
        let text = format!("{:?}", login());
        assert!(text.contains("someone"));
        assert!(!text.contains("super-secret-token"));
    }

    #[test]
    fn a_login_opens_only_on_the_same_mac_and_undamaged() {
        let sealed = seal(&login(), &[1; 16]).expect("seal");
        assert_eq!(open(&sealed, &[1; 16]).expect("open"), login());
        assert!(open(&sealed, &[2; 16]).is_err());
        let mut damaged = sealed.clone();
        damaged[NONCE_LEN] ^= 1;
        assert!(open(&damaged, &[1; 16]).is_err());
        assert!(open(&sealed[..5], &[1; 16]).is_err());
        assert_ne!(sealed, seal(&login(), &[1; 16]).expect("seal again"));
    }

    #[test]
    fn the_file_is_private_encrypted_and_removable() {
        let path = std::env::temp_dir().join(format!("lw-steam-login-{}", std::process::id()));
        assert!(load(&path).expect("missing").is_none());
        save(&path, &login()).expect("save");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, FILE_MODE);
        let text = String::from_utf8_lossy(&fs::read(&path).expect("read")).into_owned();
        assert!(!text.contains("someone") && !text.contains("super-secret-token"));
        assert_eq!(load(&path).expect("load"), Some(login()));
        assert!(remove(&path).expect("remove"));
        assert!(!remove(&path).expect("remove again"));
    }
}
