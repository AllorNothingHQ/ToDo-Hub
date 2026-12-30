//! The device token in a file, encrypted for this Windows account (DPAPI).

use std::io::ErrorKind;
use std::path::PathBuf;

use windows_dpapi::{Scope, decrypt_data, encrypt_data};

use crate::TokenStore;

const FILE: &str = "sync.token";
/// Keeps another program's DPAPI text from opening as ours by accident. Not a secret.
const PURPOSE: &[u8] = b"ToDo-Hub device token";

pub struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Self {
            path: data_dir.join(FILE),
        }
    }
}

fn say(error: impl std::fmt::Display) -> String {
    tracing::warn!(%error, "the device token file");
    "The saved connection cannot be read or written. Disconnect and connect again.".to_owned()
}

impl TokenStore for TokenFile {
    fn load(&self) -> Result<Option<String>, String> {
        let sealed = match std::fs::read(&self.path) {
            Ok(sealed) => sealed,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(say(error)),
        };
        let open = decrypt_data(&sealed, Scope::User, Some(PURPOSE)).map_err(say)?;
        String::from_utf8(open).map(Some).map_err(say)
    }

    fn save(&self, token: &str) -> Result<(), String> {
        let sealed = encrypt_data(token.as_bytes(), Scope::User, Some(PURPOSE)).map_err(say)?;
        let next = self.path.with_extension("new");
        std::fs::write(&next, sealed).map_err(say)?;
        std::fs::rename(&next, &self.path).map_err(say)
    }

    fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(say(error)),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_kept_encrypted_and_can_be_cleared() {
        let folder = tempfile::tempdir().unwrap();
        let tokens = TokenFile::new(folder.path());
        assert_eq!(tokens.load().unwrap(), None);
        let token = format!("th_invented-{}", std::process::id());
        tokens.save(&token).unwrap();
        tokens.save(&token).unwrap();
        let file = std::fs::read(folder.path().join(FILE)).unwrap();
        assert!(!file.windows(11).any(|part| part == b"th_invented"));
        assert_eq!(tokens.load().unwrap(), Some(token));
        tokens.clear().unwrap();
        tokens.clear().unwrap();
        assert_eq!(tokens.load().unwrap(), None);
    }
}
