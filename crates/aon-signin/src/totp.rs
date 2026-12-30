use std::sync::LazyLock;

use data_encoding::{BASE32_NOPAD, Encoding};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

use crate::setup::{CROCKFORD, random_code};
use crate::{display_code, hash_token, normalize_code, random, same_text};

/// Digits of an authenticator code (S-2FA-1).
pub const TOTP_DIGITS: usize = 6;
/// Seconds of one time step (S-2FA-1).
pub const TOTP_PERIOD: i64 = 30;
/// Time steps that are accepted before and after the current one (S-2FA-1).
pub const TOTP_SKEW: i64 = 1;
/// Backup codes in one set (S-2FA-4).
pub const BACKUP_CODE_COUNT: usize = 10;

/// A new random secret in base32 without padding (S-2FA-1). Show it once (S-2FA-2).
///
/// # Panics
/// If the operating system gives no random bytes.
#[must_use]
pub fn new_totp_secret() -> String {
    BASE32_NOPAD.encode(&random::<20>())
}

/// Reads base32 in any case, with or without padding and spaces.
fn decode_secret(secret: &str) -> Option<Vec<u8>> {
    static LENIENT: LazyLock<Encoding> = LazyLock::new(|| {
        let mut spec = BASE32_NOPAD.specification();
        spec.check_trailing_bits = false;
        spec.encoding().expect("a valid encoding")
    });
    let secret = secret.replace(' ', "").to_uppercase();
    LENIENT.decode(secret.trim_end_matches('=').as_bytes()).ok().filter(|key| !key.is_empty())
}

/// RFC 4226 with a choice of hash and digits: appendix B of RFC 6238 tests 8 digits and SHA-256/512 too.
pub(crate) fn hotp<M: Mac + KeyInit>(key: &[u8], counter: u64, digits: usize) -> String {
    let mut mac = <M as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(&counter.to_be_bytes());
    let sum = mac.finalize().into_bytes();
    let at = usize::from(sum[sum.len() - 1] & 15);
    let number = u32::from_be_bytes([sum[at], sum[at + 1], sum[at + 2], sum[at + 3]]) & 0x7fff_ffff;
    let all = format!("{number:010}");
    all[all.len() - digits..].to_owned()
}

/// The time step of `unix` (seconds since 1970).
#[must_use]
pub fn totp_step(unix: i64) -> i64 {
    unix.div_euclid(TOTP_PERIOD)
}

/// The code of `secret` at the time `unix`. `None` if the secret is not base32.
#[must_use]
pub fn totp_code(secret: &str, unix: i64) -> Option<String> {
    let step = u64::try_from(totp_step(unix)).ok()?;
    Some(hotp::<Hmac<Sha1>>(&decode_secret(secret)?, step, TOTP_DIGITS))
}

/// Checks a code at the time `now` (S-2FA-1). It accepts the current step and one step before or after, but
/// only a step later than `last_step`: the step of the last accepted code, 0 if there is none. So a code works
/// once. On success it returns the step of the code. Save it as the new `last_step` in the same write that
/// accepts the code.
#[must_use]
pub fn totp_verify(secret: &str, code: &str, last_step: i64, now: i64) -> Option<i64> {
    let code = code.replace(' ', "");
    if code.len() != TOTP_DIGITS || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (key, current) = (decode_secret(secret)?, totp_step(now));
    let mut found = None;
    for step in current - TOTP_SKEW..=current + TOTP_SKEW {
        let Some(counter) = u64::try_from(step).ok().filter(|_| step > last_step) else { continue };
        if same_text(&hotp::<Hmac<Sha1>>(&key, counter, TOTP_DIGITS), &code) && found.is_none() {
            found = Some(step);
        }
    }
    found
}

/// Percent-encodes everything except the unreserved characters of RFC 3986.
fn percent(text: &str) -> String {
    let encode = |b: u8| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => char::from(b).to_string(),
        _ => format!("%{b:02X}"),
    };
    text.bytes().map(encode).collect()
}

/// The `otpauth://` address for an authenticator app (S-2FA-2), usually shown as a QR code.
#[must_use]
pub fn totp_uri(issuer: &str, account: &str, secret: &str) -> String {
    let (issuer, account, secret) = (percent(issuer), percent(account), percent(secret));
    format!("otpauth://totp/{issuer}:{account}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30")
}

/// A new set of backup codes (S-2FA-4).
#[derive(Clone)]
pub struct BackupCodes {
    /// The codes. Show them once and do not store them.
    pub codes: Vec<String>,
    /// What the app stores, in the same order.
    pub hashes: Vec<String>,
}

impl std::fmt::Debug for BackupCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupCodes").finish_non_exhaustive()
    }
}

/// Makes a set of [`BACKUP_CODE_COUNT`] codes (S-2FA-4).
///
/// # Panics
/// If the operating system gives no random bytes.
#[must_use]
pub fn new_backup_codes() -> BackupCodes {
    let codes: Vec<String> = (0..BACKUP_CODE_COUNT).map(|_| display_code(&random_code())).collect();
    let hashes = codes.iter().map(|code| hash_backup_code(code)).collect();
    BackupCodes { codes, hashes }
}

/// What the app stores for a backup code: the SHA-256 (hex) of the normalized code.
#[must_use]
pub fn hash_backup_code(code: &str) -> String {
    hash_token(&normalize_code(code))
}

/// Checks a backup code against the stored hashes (S-2FA-4), each in constant time. On success it returns the
/// hashes without the used one. Save them in the same write that accepts the code.
#[must_use]
pub fn use_backup_code(input: &str, hashes: &[String]) -> Option<Vec<String>> {
    let code = normalize_code(input);
    if code.len() != 16 || !code.bytes().all(|b| CROCKFORD.contains(&b)) {
        return None;
    }
    let hash = hash_token(&code);
    let mut found = None;
    for (i, stored) in hashes.iter().enumerate() {
        if same_text(&hash, stored) && found.is_none() {
            found = Some(i);
        }
    }
    let mut rest = hashes.to_vec();
    rest.remove(found?);
    Some(rest)
}
