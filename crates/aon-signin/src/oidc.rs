use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
use form_urlencoded::Serializer;
use http::Uri;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{Clock, hash_token, lock, new_token, same_text};

/// How long a started sign-in waits for its callback (S-OIDC-3).
pub const OIDC_STATE_TTL: Duration = Duration::from_secs(10 * 60);
/// Allowed difference of the clocks in seconds (S-OIDC-5).
pub const OIDC_LEEWAY: i64 = 60;
/// The longest ID token that is read, in bytes.
pub const OIDC_MAX_ID_TOKEN: usize = 16 << 10;
/// Started sign-ins that are kept at most.
pub const OIDC_MAX_PENDING: usize = 1000;
/// The scopes if none are set.
pub const OIDC_DEFAULT_SCOPE: &str = "openid profile email";
/// The user name part of the limiter key for start and callback (S-OIDC-10):
/// `limit_key(client, SSO_LIMIT_NAME)`.
pub const SSO_LIMIT_NAME: &str = "(single sign-on)";

/// Why single sign-on was refused. The text and [`OidcError::kind`] are safe to log. Show the user one general
/// message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OidcError {
    /// A setting is missing or unusable.
    Config,
    /// The state is unknown, used or too old.
    State,
    /// The provider answered with an error, for example because the user cancelled.
    Provider,
    /// The callback came to another browser than the start.
    Binding,
    /// The callback has no code.
    Code,
    /// The ID token cannot be read.
    Malformed,
    /// The ID token names no signature algorithm.
    Alg,
    /// The ID token is from another issuer.
    Issuer,
    /// The ID token is for another client.
    Audience,
    /// The ID token was given to another client.
    AuthorizedParty,
    /// The ID token has expired.
    Expired,
    /// The ID token has no usable issue time.
    IssuedAt,
    /// The ID token is not valid yet.
    NotBefore,
    /// The ID token belongs to another sign-in.
    Nonce,
    /// The ID token has no usable subject.
    Subject,
    /// An endpoint is not https (http only to this machine).
    Endpoint,
    /// The discovery document could not be read or is not usable. The text is the reason.
    Discovery(String),
    /// Too many started sign-ins are waiting.
    Full,
    /// The token answer has no ID token.
    NoIdToken,
    /// The token endpoint could not be reached, refused the code or gave no usable answer. The text is the
    /// reason.
    Token(String),
}

impl OidcError {
    /// A short word for the log. It is the same in every language module.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::State => "state",
            Self::Provider => "provider",
            Self::Binding => "binding",
            Self::Code => "code",
            Self::Malformed => "malformed",
            Self::Alg => "alg",
            Self::Issuer => "iss",
            Self::Audience => "aud",
            Self::AuthorizedParty => "azp",
            Self::Expired => "exp",
            Self::IssuedAt => "iat",
            Self::NotBefore => "nbf",
            Self::Nonce => "nonce",
            Self::Subject => "sub",
            Self::Endpoint => "endpoint",
            Self::Discovery(_) => "discovery",
            Self::Full => "full",
            Self::NoIdToken => "id_token",
            Self::Token(_) => "token",
        }
    }
}

impl fmt::Display for OidcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "single sign-on refused ({})", self.kind())?;
        match self {
            Self::Discovery(reason) | Self::Token(reason) => write!(f, ": {reason}"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for OidcError {}

/// The PKCE S256 challenge of a verifier (S-OIDC-2).
#[must_use]
pub fn pkce_challenge(verifier: &str) -> String {
    BASE64URL_NOPAD.encode(&Sha256::digest(verifier.as_bytes()))
}

/// The scheme (lower case) and host of a full http or https address, `None` for anything else. It uses the
/// parser that the HTTP client uses too, so both see the same host.
pub(crate) fn web_address(address: &str) -> Option<(String, String)> {
    let uri: Uri = address.parse().ok().filter(|_| !address.contains('#'))?;
    let (scheme, authority) = (uri.scheme_str()?.to_ascii_lowercase(), uri.authority()?);
    let (host, all) = (authority.host(), authority.as_str());
    let good_port = matches!(all.strip_prefix(host)?, "" | ":") || authority.port_u16().is_some();
    if !matches!(&*scheme, "http" | "https") || host.is_empty() || all.contains('@') || !good_port {
        return None;
    }
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    Some((scheme, bare.to_owned()))
}

/// Whether a host is this machine: "localhost" or a loopback address.
pub(crate) fn this_machine(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// Checks the address of the provider or of one of its endpoints (S-OIDC-6): https, or http to this machine.
///
/// # Errors
/// [`OidcError::Endpoint`].
pub fn check_endpoint(address: &str) -> Result<(), OidcError> {
    let (scheme, host) = web_address(address).ok_or(OidcError::Endpoint)?;
    if scheme == "https" || this_machine(&host) { Ok(()) } else { Err(OidcError::Endpoint) }
}

pub(crate) fn trim_issuer(issuer: &str) -> &str {
    issuer.trim_end_matches('/')
}

/// The key that an account is bound to (S-OIDC-7): issuer and subject. Never bind by name or e-mail address.
#[must_use]
pub fn subject_key(issuer: &str, subject: &str) -> String {
    format!("{}|{subject}", trim_issuer(issuer))
}

/// Checks a discovery document (S-OIDC-6): the issuer must be the configured one, and every endpoint must pass
/// [`check_endpoint`].
///
/// # Errors
/// [`OidcError::Discovery`].
pub fn check_discovery(issuer: &str, document: &Value) -> Result<(), OidcError> {
    let refuse = |reason: &str| Err(OidcError::Discovery(reason.to_owned()));
    if document["issuer"].as_str().map(trim_issuer) != Some(trim_issuer(issuer)) {
        return refuse("the document names another issuer");
    }
    for name in ["authorization_endpoint", "token_endpoint", "userinfo_endpoint"] {
        let endpoint = document.get(name);
        if endpoint.is_none() && name == "userinfo_endpoint" {
            continue;
        }
        if !endpoint.and_then(Value::as_str).is_some_and(|e| check_endpoint(e).is_ok()) {
            return refuse(&format!("{name} is missing or not an https address"));
        }
    }
    Ok(())
}

/// The ID token in the answer of the token endpoint. An answer without one is an error: never use the
/// userinfo endpoint in its place (S-OIDC-5).
///
/// # Errors
/// [`OidcError::NoIdToken`].
pub fn id_token_from(answer: &Value) -> Result<String, OidcError> {
    let token = answer["id_token"].as_str().filter(|token| !token.is_empty());
    token.map(str::to_owned).ok_or(OidcError::NoIdToken)
}

/// Whether an account needs the app's own second step after single sign-on (S-OIDC-12): an administrator does,
/// unless the setting `OIDC_PROVIDER_2FA` says that the provider asks for one.
#[must_use]
pub fn sso_needs_second_step(admin: bool, provider_two_factor: bool) -> bool {
    admin && !provider_two_factor
}

/// A checked ID token.
#[derive(Clone, Debug, PartialEq)]
pub struct IdClaims {
    /// The configured issuer, without a slash at the end.
    pub issuer: String,
    /// The user's id at the provider.
    pub subject: String,
    /// All claims, for example `email` and `preferred_username`.
    pub claims: Map<String, Value>,
}

impl IdClaims {
    /// See [`subject_key`].
    #[must_use]
    pub fn key(&self) -> String {
        subject_key(&self.issuer, &self.subject)
    }
}

/// Reads one part of a token: base64url without padding of a JSON object.
fn decode_part(part: &str) -> Option<Map<String, Value>> {
    let mut spec = BASE64URL_NOPAD.specification();
    spec.check_trailing_bits = false; // as in the other modules
    serde_json::from_slice(&spec.encoding().ok()?.decode(part.as_bytes()).ok()?).ok()
}

/// Checks the claims of an ID token (S-OIDC-5) at the time `now` (`unix_now()`). It does not check the
/// signature. So the token must come straight from the provider's token endpoint, never from the browser.
///
/// # Errors
/// An [`OidcError`] that names the claim.
#[allow(clippy::cast_precision_loss)] // seconds since 1970 fit an f64 exactly
pub fn check_id_token(
    token: &str,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: i64,
) -> Result<IdClaims, OidcError> {
    let parts: Vec<&str> = token.split('.').collect();
    let [header, claims, _] = parts[..] else { return Err(OidcError::Malformed) };
    if token.len() > OIDC_MAX_ID_TOKEN {
        return Err(OidcError::Malformed);
    }
    let (Some(header), Some(claims)) = (decode_part(header), decode_part(claims)) else {
        return Err(OidcError::Malformed);
    };
    let ensure = |good: bool, error: OidcError| if good { Ok(()) } else { Err(error) };
    let text = |name: &str| claims.get(name).and_then(Value::as_str);
    let number = |name: &str| claims.get(name).filter(|v| v.is_number()).and_then(Value::as_f64);

    let alg = header.get("alg").and_then(Value::as_str).unwrap_or_default();
    ensure(!alg.is_empty() && !alg.eq_ignore_ascii_case("none"), OidcError::Alg)?;
    ensure(text("iss").map(trim_issuer) == Some(trim_issuer(issuer)), OidcError::Issuer)?;

    let audiences: Vec<&str> = match claims.get("aud") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(all)) => all.iter().map(Value::as_str).collect::<Option<_>>().ok_or(OidcError::Audience)?,
        _ => return Err(OidcError::Audience),
    };
    ensure(!client_id.is_empty() && audiences.contains(&client_id), OidcError::Audience)?;
    let good_azp = if claims.contains_key("azp") { text("azp") == Some(client_id) } else { audiences.len() == 1 };
    ensure(good_azp, OidcError::AuthorizedParty)?;

    let (now, leeway) = (now as f64, OIDC_LEEWAY as f64);
    ensure(number("exp").is_some_and(|exp| now <= exp + leeway), OidcError::Expired)?;
    ensure(number("iat").is_some_and(|iat| iat <= now + leeway), OidcError::IssuedAt)?;
    let good_nbf = !claims.contains_key("nbf") || number("nbf").is_some_and(|nbf| nbf <= now + leeway);
    ensure(good_nbf, OidcError::NotBefore)?;

    let good_nonce = !nonce.is_empty() && same_text(text("nonce").unwrap_or_default(), nonce);
    ensure(good_nonce, OidcError::Nonce)?;
    let subject = text("sub").filter(|s| !s.is_empty() && s.chars().count() <= 255);
    let subject = subject.ok_or(OidcError::Subject)?.to_owned();
    Ok(IdClaims { issuer: trim_issuer(issuer).to_owned(), subject, claims })
}

/// The settings of an [`Oidc`].
#[derive(Clone, Debug, Default)]
pub struct OidcConfig {
    /// `OIDC_ISSUER`, for example `https://idp.example`.
    pub issuer: String,
    /// `OIDC_CLIENT_ID`.
    pub client_id: String,
    /// `OIDC_REDIRECT_URL`: the full callback address that is registered at the provider (S-OIDC-9).
    pub redirect_url: String,
    /// The authorization endpoint of the discovery document.
    pub authorization_endpoint: String,
    /// The scopes. Empty means [`OIDC_DEFAULT_SCOPE`]; else `openid` must be one of them.
    pub scopes: Vec<String>,
    /// Started sign-ins that are kept at most. 0 means [`OIDC_MAX_PENDING`].
    pub max_pending: usize,
}

impl OidcConfig {
    pub(crate) fn scope(&self) -> Option<String> {
        if self.scopes.is_empty() {
            return Some(OIDC_DEFAULT_SCOPE.to_owned());
        }
        self.scopes.iter().any(|s| s == "openid").then(|| self.scopes.join(" "))
    }
}

/// The started sign-ins of one provider (S-OIDC-2 to S-OIDC-4). It makes no HTTP request: the `sso` feature
/// has the client for that.
pub struct Oidc {
    config: OidcConfig,
    clock: Clock,
    /// Key: the state.
    pending: Mutex<HashMap<String, Pending>>,
}

struct Pending {
    verifier: String,
    nonce: String,
    /// The hash of the cookie value.
    binding: String,
    link: Option<String>,
    expires: Duration,
}

impl fmt::Debug for Oidc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Oidc").field("config", &self.config).finish_non_exhaustive()
    }
}

/// A started sign-in.
#[derive(Clone)]
pub struct OidcStart {
    /// Redirect the browser to this address.
    pub url: String,
    /// The value of the binding cookie (S-OIDC-3): `session_cookie` with [`OIDC_STATE_TTL`].
    pub binding: String,
}

impl fmt::Debug for OidcStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcStart").finish_non_exhaustive()
    }
}

/// A callback that passed (S-OIDC-4).
#[derive(Clone)]
pub struct OidcCallback {
    /// The code to trade at the token endpoint.
    pub code: String,
    /// The PKCE verifier.
    pub verifier: String,
    /// The nonce that the ID token must have.
    pub nonce: String,
    /// The callback address that the sign-in was started with.
    pub redirect_url: String,
    /// The account of `start_link`. `None`: a sign-in.
    pub link: Option<String>,
}

impl fmt::Debug for OidcCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcCallback").field("link", &self.link).finish_non_exhaustive()
    }
}

impl Oidc {
    /// For one provider.
    #[must_use]
    pub fn new(config: OidcConfig) -> Self {
        Self::with(config, Clock::system())
    }

    /// With a manual clock in a test.
    #[must_use]
    pub fn with(mut config: OidcConfig, clock: Clock) -> Self {
        if config.max_pending == 0 {
            config.max_pending = OIDC_MAX_PENDING;
        }
        Self { config, clock, pending: Mutex::default() }
    }

    /// Starts a sign-in (S-OIDC-2, S-OIDC-3). Check the limiter first (S-OIDC-10).
    ///
    /// # Errors
    /// [`OidcError::Config`] or [`OidcError::Full`].
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn start(&self) -> Result<OidcStart, OidcError> {
        self.start_at(&self.config.authorization_endpoint, None)
    }

    /// Starts a round trip that binds a provider account to `account`, the signed-in user (S-OIDC-8). The
    /// callback returns it as `link`. Then compare it with the session's account, bind the key and make no new
    /// session.
    ///
    /// # Errors
    /// As [`Oidc::start`]; also [`OidcError::Config`] if `account` is empty.
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn start_link(&self, account: &str) -> Result<OidcStart, OidcError> {
        self.start_at(&self.config.authorization_endpoint, Some(account))
    }

    pub(crate) fn start_at(&self, endpoint: &str, link: Option<&str>) -> Result<OidcStart, OidcError> {
        let c = &self.config;
        let scope = c.scope().ok_or(OidcError::Config)?;
        if link == Some("")
            || c.client_id.is_empty()
            || web_address(&c.redirect_url).is_none()
            || check_endpoint(&c.issuer).is_err()
            || check_endpoint(endpoint).is_err()
        {
            return Err(OidcError::Config);
        }
        let [state, nonce, verifier, binding] = [(); 4].map(|()| new_token(""));
        let url = Serializer::new(String::new())
            .append_pair("response_type", "code")
            .append_pair("client_id", &c.client_id)
            .append_pair("redirect_uri", &c.redirect_url)
            .append_pair("scope", &scope)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .finish();
        let url = format!("{endpoint}{}{url}", if endpoint.contains('?') { '&' } else { '?' });

        let now = self.clock.elapsed();
        let mut pending = lock(&self.pending);
        if pending.len() >= c.max_pending {
            pending.retain(|_, p| now < p.expires);
            if pending.len() >= c.max_pending {
                return Err(OidcError::Full);
            }
        }
        let expires = now + OIDC_STATE_TTL;
        let link = link.map(str::to_owned);
        pending.insert(state, Pending { verifier, nonce, binding: hash_token(&binding), link, expires });
        Ok(OidcStart { url, binding })
    }

    /// Checks the callback (S-OIDC-4). `query` is the query of the request address, without the "?". `binding`
    /// is the value of the binding cookie, "" if it is missing. A state works once, whatever the answer is.
    ///
    /// # Errors
    /// [`OidcError::State`], [`OidcError::Provider`], [`OidcError::Binding`] or [`OidcError::Code`].
    pub fn callback(&self, query: &str, binding: &str) -> Result<OidcCallback, OidcError> {
        let value = |name: &str| {
            let mut pairs = form_urlencoded::parse(query.as_bytes());
            pairs.find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap_or_default()
        };
        let pending = lock(&self.pending).remove(&value("state"));
        let pending = pending.filter(|p| self.clock.elapsed() < p.expires).ok_or(OidcError::State)?;
        if !value("error").is_empty() {
            return Err(OidcError::Provider);
        }
        if binding.is_empty() || !same_text(&hash_token(binding), &pending.binding) {
            return Err(OidcError::Binding);
        }
        let code = value("code");
        if code.is_empty() {
            return Err(OidcError::Code);
        }
        let Pending { verifier, nonce, link, .. } = pending;
        Ok(OidcCallback { code, verifier, nonce, redirect_url: self.config.redirect_url.clone(), link })
    }

    /// The form for the token endpoint, URL-encoded. A client with a secret adds it: `client_secret`.
    #[must_use]
    pub fn token_form(&self, callback: &OidcCallback) -> String {
        Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", &callback.code)
            .append_pair("redirect_uri", &callback.redirect_url)
            .append_pair("client_id", &self.config.client_id)
            .append_pair("code_verifier", &callback.verifier)
            .finish()
    }

    /// [`check_id_token`] with this provider's settings, the callback's nonce and the current time.
    ///
    /// # Errors
    /// See [`check_id_token`].
    pub fn check_id_token(&self, token: &str, callback: &OidcCallback) -> Result<IdClaims, OidcError> {
        let c = &self.config;
        check_id_token(token, &c.issuer, &c.client_id, &callback.nonce, self.clock.unix())
    }
}
