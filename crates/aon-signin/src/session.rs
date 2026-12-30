use std::time::Duration;

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use http::{HeaderMap, HeaderValue, header};
use sha2::{Digest, Sha256};

use crate::random;

/// The longest a browser session may last (S-SESS-4).
pub const SESSION_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// A random 32-byte token, base64url without padding (S-SESS-1, S-TOK-1). `prefix` goes in front as it is,
/// for API tokens ("hh_"); a session has none.
///
/// # Panics
/// If the operating system gives no random bytes.
#[must_use]
pub fn new_token(prefix: &str) -> String {
    format!("{prefix}{}", BASE64URL_NOPAD.encode(&random::<32>()))
}

/// What the server stores in place of a token: its SHA-256 in hex (S-SESS-3).
#[must_use]
pub fn hash_token(token: &str) -> String {
    HEXLOWER.encode(&Sha256::digest(token.as_bytes()))
}

/// The `Set-Cookie` value for a token (S-SESS-1, S-SESS-2). `secure` is `Proxies::is_https`. A `max_age` of
/// zero deletes the cookie. Characters that a cookie value cannot hold are left out.
///
/// # Panics
/// If `name` is not a valid cookie name. It is a constant of the app.
#[must_use]
pub fn session_cookie(name: &str, token: &str, secure: bool, max_age: Duration) -> HeaderValue {
    let good_name = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    assert!(!name.is_empty() && name.bytes().all(good_name), "not a cookie name: {name:?}");
    let seconds = max_age.as_secs();
    let token = if seconds == 0 { "" } else { token };
    let token: String = token.chars().filter(|c| c.is_ascii_graphic() && !"\",;\\".contains(*c)).collect();
    let secure = if secure { " Secure;" } else { "" };
    let cookie = format!("{name}={token}; Path=/; Max-Age={seconds}; HttpOnly;{secure} SameSite=Lax");
    let mut cookie = HeaderValue::from_str(&cookie).expect("only visible ASCII is left");
    cookie.set_sensitive(true);
    cookie
}

/// The value of the first cookie called `name`. A cookie that is not text, for example one that another app on
/// this host has set, is skipped and does not hide the others.
#[must_use]
pub fn read_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let lines = headers.get_all(header::COOKIE).iter();
    lines
        .flat_map(|line| line.as_bytes().split(|b| *b == b';'))
        .filter_map(|pair| std::str::from_utf8(pair).ok()?.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}
