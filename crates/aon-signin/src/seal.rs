use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fmt, thread};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use data_encoding::BASE64;

use crate::random;

/// The name of the key file in a new app. An app that already has a key file under another name keeps that
/// name: another key cannot open what the old one sealed.
pub const KEY_FILE_NAME: &str = "signin.key";
/// The length of the key and of the key file in bytes (AES-256).
pub const KEY_LEN: usize = 32;

const NONCE_LEN: usize = 12;

/// Where the key file is: `setting` (the app's own setting for another path) if it is not empty, else `name`
/// in `data_dir`. Without a name it is [`KEY_FILE_NAME`].
#[must_use]
pub fn key_path(setting: &str, data_dir: &Path, name: Option<&str>) -> PathBuf {
    match setting.trim() {
        "" => data_dir.join(name.filter(|n| !n.is_empty()).unwrap_or(KEY_FILE_NAME)),
        path => path.into(),
    }
}

/// Why a text could not be sealed or opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealError {
    /// `seal` needs an account.
    NoAccount,
    /// The text is too long to seal.
    TooLong,
    /// The key does not have [`KEY_LEN`] bytes.
    KeyLength,
    /// Another key, another account or a changed value.
    CannotOpen,
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoAccount => "sealing needs an account",
            Self::TooLong => "the text is too long to seal",
            Self::KeyLength => "the key must be 32 bytes",
            Self::CannotOpen => "the sealed text cannot be opened with this key and account",
        })
    }
}

impl std::error::Error for SealError {}

/// Seals short texts, such as authenticator secrets, with AES-256-GCM (S-2FA-2, S-2FA-9).
pub struct Sealer {
    cipher: Aes256Gcm,
    created: bool,
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sealer").field("created", &self.created).finish_non_exhaustive()
    }
}

impl Sealer {
    /// From a key that the app already holds. Most apps use [`Sealer::from_file`].
    ///
    /// # Errors
    /// [`SealError::KeyLength`] if the key does not have [`KEY_LEN`] bytes.
    pub fn from_key(key: &[u8]) -> Result<Self, SealError> {
        let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SealError::KeyLength)?;
        Ok(Self { cipher, created: false })
    }

    /// Reads the key file, or makes it with a random key (mode 0600 on Unix) if it does not exist. A file that
    /// is not 32 bytes is an error and is never replaced.
    ///
    /// Call it when the server starts, never in a command such as `reset-password`: a command run as root
    /// would leave a key file that the server cannot read.
    ///
    /// # Errors
    /// If the file cannot be read or made, or has another length.
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let (key, created) = match read_key(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => make_key(path)?,
            key => (key?, false),
        };
        let sealer = Self::from_key(&key).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Self { created, ..sealer })
    }

    /// Whether [`Sealer::from_file`] made a new key file. Log it ("back it up with the data"). If the app
    /// already has sealed secrets, the old key file is missing and they cannot be opened.
    #[must_use]
    pub fn created(&self) -> bool {
        self.created
    }

    /// Encrypts `text` for one account: standard base64 of nonce, ciphertext and tag. `account` is bound to the
    /// result, so a sealed text that is copied to another account does not open. Use "user:" and the id of the
    /// account, which never changes. An app that already seals with another value keeps it.
    ///
    /// # Errors
    /// [`SealError::NoAccount`] if `account` is empty.
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn seal(&self, text: &str, account: &str) -> Result<String, SealError> {
        self.seal_with(random::<NONCE_LEN>(), text, account)
    }

    pub(crate) fn seal_with(&self, nonce: [u8; NONCE_LEN], text: &str, account: &str) -> Result<String, SealError> {
        if account.is_empty() {
            return Err(SealError::NoAccount);
        }
        let payload = Payload { msg: text.as_bytes(), aad: account.as_bytes() };
        let secret = self.cipher.encrypt(&Nonce::from(nonce), payload).map_err(|_| SealError::TooLong)?;
        Ok(BASE64.encode(&[&nonce[..], &secret].concat()))
    }

    /// The text that `seal` was given. An empty account opens texts that an app sealed before 2.1 without an
    /// account. Remove an app's own prefix ("gcm1:") first.
    ///
    /// # Errors
    /// [`SealError::CannotOpen`].
    pub fn open(&self, sealed: &str, account: &str) -> Result<String, SealError> {
        let open = || {
            let raw = BASE64.decode(sealed.as_bytes()).ok()?;
            let (nonce, secret) = raw.split_first_chunk::<NONCE_LEN>()?;
            let payload = Payload { msg: secret, aad: account.as_bytes() };
            String::from_utf8(self.cipher.decrypt(&Nonce::from(*nonce), payload).ok()?).ok()
        };
        open().ok_or(SealError::CannotOpen)
    }
}

fn read_key(path: &Path) -> io::Result<Vec<u8>> {
    // Another process may have made the file and not written it yet: give it a moment.
    for _ in 0..20 {
        let key = fs::read(path)?;
        if key.len() >= KEY_LEN {
            return Ok(key);
        }
        thread::sleep(Duration::from_millis(50));
    }
    fs::read(path)
}

/// Makes the key file. The second value is false if another process made it first.
fn make_key(path: &Path) -> io::Result<(Vec<u8>, bool)> {
    let (mut dir, mut file) = (DirBuilder::new(), OpenOptions::new());
    dir.recursive(true);
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dir.mode(0o700);
        file.mode(0o600);
    }
    if let Some(parent) = path.parent() {
        dir.create(parent)?;
    }
    let key = random::<KEY_LEN>();
    let mut file = match file.open(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok((read_key(path)?, false)),
        file => file?,
    };
    if let Err(e) = file.write_all(&key).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path); // our own new file, not complete
        return Err(e);
    }
    Ok((key.to_vec(), true))
}
