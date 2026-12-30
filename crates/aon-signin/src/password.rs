use std::fmt;
use std::sync::LazyLock;

use argon2::{Algorithm, Argon2, Params, Version};
use data_encoding::{BASE64_NOPAD, Encoding};
use sha2::{Sha256, Sha512};
use subtle::ConstantTimeEq;

use crate::random;

/// Memory of a new argon2id hash in KiB (S-PASS-1): the OWASP minimum, fits a Raspberry Pi.
pub const ARGON_MEMORY: u32 = 19_456;
/// Passes of a new argon2id hash (S-PASS-1).
pub const ARGON_TIME: u32 = 2;
/// Threads of a new argon2id hash (S-PASS-1).
pub const ARGON_THREADS: u32 = 1;
const ARGON_KEY: usize = 32;

/// The shortest new password, in characters (S-PASS-4).
pub const MIN_PASSWORD_CHARS: usize = 12;
/// The longest new password, in bytes (S-PASS-4).
pub const MAX_PASSWORD_BYTES: usize = 256;

/// Why a new password is refused (S-PASS-4). The text can be shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyError {
    /// Fewer than [`MIN_PASSWORD_CHARS`] characters.
    Short,
    /// More than [`MAX_PASSWORD_BYTES`] bytes.
    Long,
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => write!(f, "use at least {MIN_PASSWORD_CHARS} characters"),
            Self::Long => write!(f, "use at most {MAX_PASSWORD_BYTES} bytes"),
        }
    }
}

impl std::error::Error for PolicyError {}

/// Checks a new password (S-PASS-4).
///
/// # Errors
/// See [`PolicyError`].
pub fn check_policy(password: &str) -> Result<(), PolicyError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        Err(PolicyError::Short)
    } else if password.len() > MAX_PASSWORD_BYTES {
        Err(PolicyError::Long)
    } else {
        Ok(())
    }
}

/// The argon2id PHC string of a password (S-PASS-1). It takes some tens of milliseconds and 19 MiB.
///
/// # Panics
/// If the operating system gives no random bytes.
#[must_use]
pub fn hash_password(password: &str) -> String {
    let salt = random::<16>();
    let cost = ArgonCost { memory: ARGON_MEMORY, time: ARGON_TIME, threads: ARGON_THREADS };
    let key = argon2id(password, &salt, cost, ARGON_KEY).expect("the settings are valid");
    let (salt, key) = (BASE64_NOPAD.encode(&salt), BASE64_NOPAD.encode(&key));
    format!("$argon2id$v=19$m={ARGON_MEMORY},t={ARGON_TIME},p={ARGON_THREADS}${salt}${key}")
}

/// The answer of [`verify`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Verified {
    /// The password is right.
    pub ok: bool,
    /// The password is right, and the stored hash should be replaced with `hash_password` (S-PASS-3).
    pub needs_rehash: bool,
}

/// An argon2id cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArgonCost {
    /// Memory in KiB.
    pub memory: u32,
    /// Passes.
    pub time: u32,
    /// Threads.
    pub threads: u32,
}

/// Checks a password against a stored hash (S-PASS-2): argon2id, or the older bcrypt, scrypt and PBKDF2. An
/// unknown or damaged hash is a wrong password.
///
/// It spends the cost that the stored hash names. Use [`verify_bounded`] if code that the app does not trust
/// can write stored hashes (S-PASS-6).
pub fn verify(password: &str, stored: &str) -> Verified {
    if password.len() > MAX_PASSWORD_BYTES * 4 {
        return Verified::default();
    }
    if let Some(hash) = Argon2id::parse(stored) {
        return hash.verify(password);
    }
    let parts: Vec<&str> = stored.split('$').collect();
    let ok = match parts[..] {
        ["", "2a" | "2b" | "2y", ..] => bcrypt::verify(password, stored).unwrap_or(false),
        ["", "scrypt", cost, salt, key] => scrypt_ok(password, cost, salt, key).unwrap_or(false),
        ["", kind @ ("pbkdf2-sha256" | "pbkdf2-sha512"), rounds, salt, key] => {
            pbkdf2_ok(password, kind, rounds, salt, key).unwrap_or(false)
        }
        _ => false,
    };
    Verified { ok, needs_rehash: ok }
}

/// [`verify`] for stored hashes that code the app does not trust may have written (S-PASS-6, S-PASS-7). It
/// accepts only argon2id. A hash whose memory, time or threads is above `max`, or whose salt or key is longer
/// than 64 bytes, is a wrong password and costs nothing.
pub fn verify_bounded(password: &str, stored: &str, max: ArgonCost) -> Verified {
    let bounded = |h: &Argon2id| {
        h.cost.memory <= max.memory
            && h.cost.time <= max.time
            && h.cost.threads <= max.threads
            && h.salt.len() <= 64
            && h.key.len() <= 64
    };
    if password.len() > MAX_PASSWORD_BYTES * 4 {
        return Verified::default();
    }
    Argon2id::parse(stored).filter(bounded).map_or_else(Verified::default, |hash| hash.verify(password))
}

// The current settings, with a salt and a key of zeros: no password is known to fit it.
const NOBODY: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Takes as long as [`verify`] with a current hash. Call it when the user does not exist (S-PASS-5).
pub fn verify_dummy(password: &str) {
    let _ = std::hint::black_box(verify(password, NOBODY));
}

struct Argon2id {
    cost: ArgonCost,
    salt: Vec<u8>,
    key: Vec<u8>,
}

impl Argon2id {
    /// Reads `$argon2id$v=19$m=..,t=..,p=..$salt$key`.
    fn parse(stored: &str) -> Option<Self> {
        let parts: Vec<&str> = stored.split('$').collect();
        let ["", "argon2id", "v=19", cost, salt, key] = parts[..] else { return None };
        let [memory, time, threads] = numbers(cost, ["m", "t", "p"])?;
        let (salt, key) = (decode(salt)?, decode(key)?);
        Some(Self { cost: ArgonCost { memory, time, threads }, salt, key })
    }

    fn verify(&self, password: &str) -> Verified {
        let key = argon2id(password, &self.salt, self.cost, self.key.len());
        let ok = key.is_some_and(|key| key.ct_eq(&self.key).into());
        let weak = self.cost.memory < ARGON_MEMORY
            || self.cost.time < ARGON_TIME
            || self.cost.threads < ARGON_THREADS
            || self.key.len() < ARGON_KEY;
        Verified { ok, needs_rehash: ok && weak }
    }
}

/// `None` for settings that argon2 does not allow, such as an empty key.
fn argon2id(password: &str, salt: &[u8], cost: ArgonCost, len: usize) -> Option<Vec<u8>> {
    let params = Params::new(cost.memory, cost.time, cost.threads, Some(len)).ok()?;
    let mut key = vec![0; len];
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon.hash_password_into(password.as_bytes(), salt, &mut key).ok()?;
    Some(key)
}

fn scrypt_ok(password: &str, cost: &str, salt: &str, key: &str) -> Option<bool> {
    let [ln, r, p] = numbers(cost, ["ln", "r", "p"])?;
    // The crate multiplies r and p as 32-bit numbers: keep the product in range before it does.
    if !(1..=30).contains(&ln) || r.checked_mul(p)? >= 1 << 30 {
        return None;
    }
    let params = scrypt::Params::new(u8::try_from(ln).ok()?, r, p).ok()?;
    let (salt, want) = (decode(salt)?, decode(key)?);
    let mut got = vec![0; want.len()];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut got).ok()?;
    Some(got.ct_eq(&want).into())
}

fn pbkdf2_ok(password: &str, kind: &str, rounds: &str, salt: &str, key: &str) -> Option<bool> {
    let rounds = number(rounds).filter(|n| (1..=10_000_000).contains(n))?;
    let (salt, want) = (decode(salt)?, decode(key)?);
    if want.is_empty() {
        return None;
    }
    let mut got = vec![0; want.len()];
    if kind == "pbkdf2-sha512" {
        pbkdf2::pbkdf2_hmac::<Sha512>(password.as_bytes(), &salt, rounds, &mut got);
    } else {
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, rounds, &mut got);
    }
    Some(got.ct_eq(&want).into())
}

/// Digits only: `parse` alone would also take "+5".
fn number(text: &str) -> Option<u32> {
    text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok())?
}

/// Reads "m=1,t=2,p=3" with exactly these names in this order.
fn numbers<const N: usize>(text: &str, names: [&str; N]) -> Option<[u32; N]> {
    let mut fields = text.split(',');
    let mut values = [0; N];
    for (value, name) in values.iter_mut().zip(names) {
        *value = number(fields.next()?.strip_prefix(name)?.strip_prefix('=')?)?;
    }
    fields.next().is_none().then_some(values)
}

/// Reads standard base64 or passlib's adapted base64 ("." for "+"), with or without padding (S-PASS-2). Unused
/// bits in the last character may be set, as in the other modules.
fn decode(text: &str) -> Option<Vec<u8>> {
    static LENIENT: LazyLock<Encoding> = LazyLock::new(|| {
        let mut spec = BASE64_NOPAD.specification();
        spec.check_trailing_bits = false;
        spec.translate.from.push('.');
        spec.translate.to.push('+');
        spec.encoding().expect("a valid encoding")
    });
    LENIENT.decode(text.trim_end_matches('=').as_bytes()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dummy_hash_costs_as_much_as_a_new_one() {
        // A dummy that cannot be read would answer at once and tell which users exist.
        let (nobody, new) = (Argon2id::parse(NOBODY).unwrap(), Argon2id::parse(&hash_password("x")).unwrap());
        assert_eq!((nobody.cost, nobody.salt.len(), nobody.key.len()), (new.cost, new.salt.len(), new.key.len()));
    }
}
