//! Cross-site requests (section 6).

use http::Method;

use crate::{Proxies, RequestInfo};

/// Headers that a page of another site can send without a CORS preflight (S-CSRF-7).
const SAFELISTED: [&str; 5] = ["accept", "accept-language", "content-language", "content-type", "range"];

fn safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn allows(allowed: &[String], origin: &str) -> bool {
    let bare = |s: &str| s.trim().trim_end_matches('/').to_ascii_lowercase();
    !bare(origin).is_empty() && allowed.iter().any(|a| bare(a) == bare(origin))
}

/// The host and port of an origin ("scheme://host:port"). Anything more than that is not an origin.
fn origin_host(origin: &str) -> Option<&str> {
    let (scheme, host) = origin.split_once("://")?;
    let host = host.strip_suffix('/').unwrap_or(host);
    (!scheme.is_empty() && !host.is_empty() && !host.contains(['/', '\\', '?', '#', '@'])).then_some(host)
}

impl Proxies {
    /// Checks a request that a session cookie or a proxy header authenticates (S-CSRF-4, 1, 6, 2 and 7).
    /// Sign-in and setup are checked too. A request that is authenticated only by a bearer token or an API
    /// key skips it (S-CSRF-3). `false` means: answer 403.
    ///
    /// `allowed` lists extra full origins (`CORS_ORIGINS`), for example `https://phone.example`.
    /// `script_headers` are the app's own script headers, for example `X-Mail-Hub`.
    #[must_use]
    pub fn check_write(&self, r: &RequestInfo<'_>, allowed: &[String], script_headers: &[&str]) -> bool {
        if safe(r.method) {
            return true;
        }
        let (origin, site) = (r.header("origin"), r.header("sec-fetch-site"));
        match site.as_str() {
            "" => {}
            // S-CSRF-6: a page with Referrer-Policy no-referrer sends "null" for its own forms.
            "same-origin" | "none" if origin.is_empty() || origin == "null" => return true,
            "same-origin" | "none" => {}
            _ => return allows(allowed, &origin),
        }
        if !origin.is_empty() {
            return self.check_origin(r, allowed);
        }
        r.header("content-type").to_ascii_lowercase().starts_with("application/json")
            || r.header("x-aon-request") == "1"
            || script_headers.iter().map(|name| name.trim()).any(|name| {
                !SAFELISTED.iter().any(|s| s.eq_ignore_ascii_case(name)) && !r.header(name).trim().is_empty()
            })
    }

    /// Only S-CSRF-1: the host of `Origin` must be the request host, `X-Forwarded-Host` from a trusted proxy,
    /// or an allowed origin. A missing `Origin` passes. `check_write` is the full check.
    #[must_use]
    pub fn check_origin(&self, r: &RequestInfo<'_>, allowed: &[String]) -> bool {
        let origin = r.header("origin");
        if safe(r.method) || origin.is_empty() {
            return true;
        }
        if origin == "null" {
            return false;
        }
        if allows(allowed, &origin) {
            return true;
        }
        let Some(host) = origin_host(&origin) else { return false };
        if host.eq_ignore_ascii_case(r.host) {
            return true;
        }
        let forwarded = r.header("x-forwarded-host");
        let first = forwarded.split(',').next().unwrap_or_default().trim();
        self.trusted_peer(r) && host.eq_ignore_ascii_case(first)
    }
}
