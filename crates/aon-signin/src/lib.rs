//! Rust reference module of the `AoN` Sign-In Spec (`SPEC.md` in the aon-signin repo). Rule IDs such as
//! S-PASS-1 point at the spec.
//!
//! The core has no web framework and does no I/O: it reads requests through the types of the `http` crate,
//! which axum, hyper and tonic use too. Users, sessions and tokens are stored by the app. The optional
//! parts are Cargo features: `second-step`, `oidc`, `sso` and `seal`.
//!
//! Hashing, verifying and the calls of `Sso` that reach the provider block the thread. In an async app, run
//! them on a blocking thread (`tokio::task::spawn_blocking`).

mod clock;
mod limit;
mod net;
mod password;
mod session;
mod setup;
mod write;

pub use clock::{Clock, unix_now};
pub use limit::{Attempt, Limiter, LimiterOptions, limit_key};
pub use net::{Client, FORWARDING_HEADERS, MACHINE_HEADERS, Proxies, RequestInfo, is_machine};
pub use password::{
    ARGON_MEMORY, ARGON_THREADS, ARGON_TIME, ArgonCost, MAX_PASSWORD_BYTES, MIN_PASSWORD_CHARS, PolicyError, Verified,
    check_policy, hash_password, verify, verify_bounded, verify_dummy,
};
pub use session::{SESSION_MAX_AGE, hash_token, new_token, read_cookie, session_cookie};
pub use setup::{ClaimError, MAX_SETUP_TRIES, Reservation, SetupCode, SetupRefused, display_code, normalize_code};

#[cfg(feature = "oidc")]
mod oidc;
#[cfg(feature = "seal")]
mod seal;
#[cfg(feature = "sso")]
mod sso;
#[cfg(feature = "second-step")]
mod step;
#[cfg(feature = "second-step")]
mod totp;

#[cfg(feature = "oidc")]
pub use oidc::{
    IdClaims, OIDC_DEFAULT_SCOPE, OIDC_LEEWAY, OIDC_MAX_ID_TOKEN, OIDC_MAX_PENDING, OIDC_STATE_TTL, Oidc, OidcCallback,
    OidcConfig, OidcError, OidcStart, SSO_LIMIT_NAME, check_discovery, check_endpoint, check_id_token, id_token_from,
    pkce_challenge, sso_needs_second_step, subject_key,
};
#[cfg(feature = "seal")]
pub use seal::{KEY_FILE_NAME, KEY_LEN, SealError, Sealer, key_path};
#[cfg(feature = "sso")]
pub use sso::{
    ProviderAnswer, ProviderRequest, SSO_COOKIE, SSO_MAX_ANSWER, SSO_REFRESH, SSO_RETRY, SSO_TIMEOUT, Sso, SsoBegin,
    SsoConfig, SsoConfigError, SsoFinish, SsoOutcome, Transport,
};
#[cfg(feature = "second-step")]
pub use step::{
    CheckError, Checked, MAX_SECOND_STEP_TRIES, PendingFull, SECOND_STEP_TTL, SecondStep, SecondStepOptions, StepCheck,
    StepRefused,
};
#[cfg(feature = "second-step")]
pub use totp::{
    BACKUP_CODE_COUNT, BackupCodes, TOTP_DIGITS, TOTP_PERIOD, TOTP_SKEW, hash_backup_code, new_backup_codes,
    new_totp_secret, totp_code, totp_step, totp_uri, totp_verify, use_backup_code,
};

#[cfg(test)]
mod conformance;
#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `m`, also after a panic in another thread: every change made under these locks is complete in
/// itself, so the state is good.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Random bytes from the operating system. Without them nothing here is safe, so a failure is a panic.
fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the operating system gives no random bytes");
    bytes
}

/// Compares two texts in constant time. Only their lengths can leak.
fn same_text(a: &str, b: &str) -> bool {
    subtle::ConstantTimeEq::ct_eq(a.as_bytes(), b.as_bytes()).into()
}
