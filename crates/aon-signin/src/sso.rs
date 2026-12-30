use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use http::{HeaderMap, HeaderValue, Method, header};
use serde_json::Value;

use crate::oidc::{this_machine, trim_issuer, web_address};
use crate::{
    Clock, IdClaims, OIDC_STATE_TTL, Oidc, OidcConfig, OidcError, OidcStart, check_discovery, check_endpoint,
    id_token_from, lock, read_cookie, session_cookie,
};

/// The usual name of the binding cookie (S-OIDC-3). Browsers share cookies between the ports of one host, so
/// apps on one server SHOULD each set their own with [`Sso::with_cookie`].
pub const SSO_COOKIE: &str = "aon_oidc";
/// The time one provider request may take.
pub const SSO_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a discovery document is used before it is read again.
pub const SSO_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
/// How long the last good document is used after a refresh failed.
pub const SSO_RETRY: Duration = Duration::from_secs(60);
/// The longest provider answer that is read, in bytes.
pub const SSO_MAX_ANSWER: usize = 64 << 10;

/// The single sign-on settings (section 11).
#[derive(Clone, Default)]
pub struct SsoConfig {
    /// `OIDC_ISSUER`, for example `https://idp.example`.
    pub issuer: String,
    /// `OIDC_CLIENT_ID`.
    pub client_id: String,
    /// `OIDC_CLIENT_SECRET`, empty for a public client. Never write it to a log or a template (S-OIDC-9).
    pub client_secret: String,
    /// `OIDC_REDIRECT_URL`: the full callback address that is registered at the provider.
    pub redirect_url: String,
    /// `OIDC_SCOPES`. Empty means "openid profile email".
    pub scopes: Vec<String>,
    /// `OIDC_PROVIDER_2FA`, off by default: the second argument of `sso_needs_second_step`.
    pub provider_two_factor: bool,
}

impl fmt::Debug for SsoConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SsoConfig")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("redirect_url", &self.redirect_url)
            .finish_non_exhaustive()
    }
}

impl SsoConfig {
    /// Reads the `OIDC_*` environment variables.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the `OIDC_*` settings from the app's own source.
    #[must_use]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| lookup(name).unwrap_or_default().trim().to_owned();
        let split = |c: char| c == ',' || c.is_whitespace();
        Self {
            issuer: get("OIDC_ISSUER"),
            client_id: get("OIDC_CLIENT_ID"),
            client_secret: get("OIDC_CLIENT_SECRET"),
            redirect_url: get("OIDC_REDIRECT_URL"),
            scopes: get("OIDC_SCOPES").split(split).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
            provider_two_factor: matches!(
                get("OIDC_PROVIDER_2FA").to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
        }
    }
}

/// An unusable setting. Log it and treat single sign-on as off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsoConfigError {
    /// `OIDC_ISSUER`.
    Issuer,
    /// `OIDC_REDIRECT_URL`.
    RedirectUrl,
    /// `OIDC_SCOPES`.
    Scopes,
}

impl fmt::Display for SsoConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Issuer => "OIDC_ISSUER must be an https address (http only to this machine)",
            Self::RedirectUrl => "OIDC_REDIRECT_URL must be the full callback address registered at the provider",
            Self::Scopes => "OIDC_SCOPES must contain openid",
        })
    }
}

impl std::error::Error for SsoConfigError {}

/// One request to the provider.
pub struct ProviderRequest {
    /// GET or POST.
    pub method: Method,
    /// The full address. It has passed `check_endpoint`.
    pub url: String,
    /// The body of a POST, already URL-encoded (`application/x-www-form-urlencoded`). It holds the client
    /// secret and the code: do not log it.
    pub form: Option<String>,
}

impl fmt::Debug for ProviderRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRequest").field("method", &self.method).field("url", &self.url).finish_non_exhaustive()
    }
}

/// The provider's answer.
#[derive(Clone)]
pub struct ProviderAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body. It matters only if the status is 200.
    pub body: Vec<u8>,
}

impl fmt::Debug for ProviderAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderAnswer").field("status", &self.status).finish_non_exhaustive()
    }
}

/// Makes the provider requests. The built-in one uses `ureq` with the root certificates of Mozilla. An app
/// whose provider has a certificate of its own authority brings its own.
///
/// It must not follow redirects (S-OIDC-6), must give up after [`SSO_TIMEOUT`], and must not read more than
/// [`SSO_MAX_ANSWER`] bytes by much. The error text goes to the log.
pub trait Transport: Send + Sync {
    /// Sends the request with `Accept: application/json`.
    ///
    /// # Errors
    /// The reason why there is no answer.
    fn send(&self, request: &ProviderRequest) -> Result<ProviderAnswer, String>;
}

struct Ureq {
    /// Uses the proxy of the environment (`HTTPS_PROXY`, `NO_PROXY`), if there is one.
    usual: ureq::Agent,
    /// For a provider on this machine. A proxy would get the client secret in clear text, and "localhost"
    /// would be the proxy's own machine.
    direct: ureq::Agent,
}

impl Ureq {
    fn new() -> Self {
        let config = || {
            ureq::Agent::config_builder()
                .max_redirects(0)
                .max_redirects_will_error(false)
                .http_status_as_error(false)
                .timeout_global(Some(SSO_TIMEOUT))
                // Requests are rare. A kept connection would mostly be one that the provider has closed.
                .max_idle_connections(0)
        };
        Self { usual: config().build().into(), direct: config().proxy(None).build().into() }
    }
}

impl Transport for Ureq {
    fn send(&self, request: &ProviderRequest) -> Result<ProviderAnswer, String> {
        let json = "application/json";
        let local = web_address(&request.url).is_some_and(|(_, host)| this_machine(&host));
        let agent = if local { &self.direct } else { &self.usual };
        let answer = match &request.form {
            None => agent.get(&request.url).header(header::ACCEPT, json).call(),
            Some(form) => agent
                .post(&request.url)
                .header(header::ACCEPT, json)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .send(form),
        };
        let mut answer = answer.map_err(|e| e.to_string())?;
        let status = answer.status().as_u16();
        let body = if status == 200 {
            let limited = answer.body_mut().with_config().limit(SSO_MAX_ANSWER as u64);
            limited.read_to_vec().map_err(|e| e.to_string())?
        } else {
            Vec::new()
        };
        Ok(ProviderAnswer { status, body })
    }
}

/// The HTTP side of single sign-on (S-OIDC-11) for one provider. It reads the discovery document, makes the
/// binding cookie, trades the code and checks the ID token.
///
/// It knows no accounts and no limiter: the app decides which account a key belongs to (S-OIDC-7, S-OIDC-8)
/// and counts tries (S-OIDC-10). The calls block for up to [`SSO_TIMEOUT`] per request.
pub struct Sso {
    config: SsoConfig,
    oidc: Oidc,
    cookie: String,
    transport: Box<dyn Transport>,
    clock: Clock,
    /// One discovery request at a time.
    fetch: Mutex<()>,
    found: Mutex<Found>,
}

#[derive(Default)]
struct Found {
    /// The authorization and the token endpoint of the last good document.
    endpoints: Option<(String, String)>,
    until: Duration,
    /// Finished discovery requests.
    tries: u64,
    /// Why the last one failed. `None` after a good one.
    error: Option<OidcError>,
}

impl fmt::Debug for Sso {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sso").field("config", &self.config).field("cookie", &self.cookie).finish_non_exhaustive()
    }
}

/// A started round trip.
#[derive(Clone)]
pub struct SsoBegin {
    /// Redirect the browser to this address.
    pub url: String,
    /// The `Set-Cookie` value of the binding cookie. Send it with the redirect.
    pub cookie: HeaderValue,
}

impl fmt::Debug for SsoBegin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SsoBegin").finish_non_exhaustive()
    }
}

/// The answer of [`Sso::finish`].
#[derive(Clone, Debug)]
#[must_use]
pub struct SsoFinish {
    /// The `Set-Cookie` value that deletes the binding cookie. Send it with every answer, also after an error.
    pub clear_cookie: HeaderValue,
    /// What happened.
    pub result: Result<SsoOutcome, OidcError>,
}

/// A round trip that passed.
#[derive(Clone, Debug, PartialEq)]
pub enum SsoOutcome {
    /// A sign-in: find the account that is bound to `claims.key()`.
    SignIn(IdClaims),
    /// The end of [`Sso::begin_link`]. Bind `claims.key()` only if the request's session belongs to `account`,
    /// and make no session (S-OIDC-8).
    Link {
        /// The account that the round trip was started for.
        account: String,
        /// The checked ID token.
        claims: IdClaims,
    },
}

impl Sso {
    /// `Ok(None)` while single sign-on is off: `OIDC_ISSUER`, `OIDC_CLIENT_ID` and `OIDC_REDIRECT_URL` are not
    /// all set. Then the app shows no button and its routes answer 404.
    ///
    /// # Errors
    /// See [`SsoConfigError`].
    pub fn new(config: SsoConfig) -> Result<Option<Self>, SsoConfigError> {
        if config.issuer.is_empty() || config.client_id.is_empty() || config.redirect_url.is_empty() {
            return Ok(None);
        }
        check_endpoint(&config.issuer).map_err(|_| SsoConfigError::Issuer)?;
        web_address(&config.redirect_url).ok_or(SsoConfigError::RedirectUrl)?;
        let clock = Clock::system();
        let oidc = Self::oidc_for(&config, &clock).ok_or(SsoConfigError::Scopes)?;
        Ok(Some(Self {
            config,
            oidc,
            cookie: SSO_COOKIE.to_owned(),
            transport: Box::new(Ureq::new()),
            clock,
            fetch: Mutex::default(),
            found: Mutex::default(),
        }))
    }

    fn oidc_for(config: &SsoConfig, clock: &Clock) -> Option<Oidc> {
        let oidc = OidcConfig {
            issuer: config.issuer.clone(),
            client_id: config.client_id.clone(),
            redirect_url: config.redirect_url.clone(),
            scopes: config.scopes.clone(),
            ..OidcConfig::default()
        };
        oidc.scope()?;
        Some(Oidc::with(oidc, clock.clone()))
    }

    /// Uses another name for the binding cookie.
    ///
    /// # Panics
    /// If `name` is not a valid cookie name. It is a constant of the app.
    #[must_use]
    pub fn with_cookie(mut self, name: &str) -> Self {
        let _ = session_cookie(name, "", false, Duration::ZERO);
        name.clone_into(&mut self.cookie);
        self
    }

    /// Uses another HTTP client.
    #[must_use]
    pub fn with_transport(mut self, transport: impl Transport + 'static) -> Self {
        self.transport = Box::new(transport);
        self
    }

    /// Uses a manual clock in a test. Set it before the first use.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.oidc = Self::oidc_for(&self.config, &clock).expect("`new` has checked the scopes");
        self.clock = clock;
        self
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &SsoConfig {
        &self.config
    }

    #[cfg(test)]
    pub(crate) fn oidc(&self) -> &Oidc {
        &self.oidc
    }

    /// Sends one request and reads the JSON object of a 200 answer.
    fn ask(&self, method: Method, url: String, form: Option<String>) -> Result<Value, String> {
        let answer = self.transport.send(&ProviderRequest { method, url, form })?;
        if answer.status != 200 {
            return Err(format!("HTTP {}", answer.status));
        }
        if answer.body.len() > SSO_MAX_ANSWER {
            return Err("the answer is too long".to_owned());
        }
        serde_json::from_slice(&answer.body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "the answer is not a JSON object".to_owned())
    }

    /// The endpoints, if the document is not too old. Else the number of finished requests.
    fn fresh(&self) -> Result<(String, String), u64> {
        let found = lock(&self.found);
        found.endpoints.clone().filter(|_| self.clock.elapsed() < found.until).ok_or(found.tries)
    }

    /// Reads the provider's discovery document if there is none yet or it is older than [`SSO_REFRESH`].
    /// `begin` calls it, so an app needs it only to log at start whether the provider can be reached.
    ///
    /// A failed refresh keeps the last good document. Calls that wait for a running request share its answer,
    /// so a provider that does not answer makes them wait once and not one after the other.
    ///
    /// # Errors
    /// [`OidcError::Discovery`] with the reason if there is no good document yet.
    pub fn discover(&self) -> Result<(), OidcError> {
        self.endpoints().map(|_| ())
    }

    fn endpoints(&self) -> Result<(String, String), OidcError> {
        let seen = match self.fresh() {
            Ok(endpoints) => return Ok(endpoints),
            Err(tries) => tries,
        };
        let _one = lock(&self.fetch);
        if let Ok(endpoints) = self.fresh() {
            return Ok(endpoints); // another call read it meanwhile
        }
        {
            let found = lock(&self.found);
            if let Some(error) = found.error.clone().filter(|_| found.tries != seen) {
                return Err(error); // another call failed meanwhile
            }
        }
        let url = format!("{}/.well-known/openid-configuration", trim_issuer(&self.config.issuer));
        let answer = self.ask(Method::GET, url, None).map_err(OidcError::Discovery).and_then(|document| {
            check_discovery(&self.config.issuer, &document)?;
            let text = |name: &str| document[name].as_str().unwrap_or_default().to_owned();
            Ok((text("authorization_endpoint"), text("token_endpoint")))
        });
        let mut found = lock(&self.found);
        found.tries += 1;
        found.error = None;
        let now = self.clock.elapsed();
        match answer {
            Ok(endpoints) => {
                found.endpoints = Some(endpoints.clone());
                found.until = now + SSO_REFRESH;
                Ok(endpoints)
            }
            Err(error) => {
                if let Some(endpoints) = found.endpoints.clone() {
                    found.until = now + SSO_RETRY;
                    return Ok(endpoints);
                }
                found.error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Starts a sign-in. `secure` is `Proxies::is_https` (S-SESS-2). Check the limiter first (S-OIDC-10).
    ///
    /// # Errors
    /// [`OidcError::Discovery`] if the provider cannot be used, or [`OidcError::Full`].
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn begin(&self, secure: bool) -> Result<SsoBegin, OidcError> {
        self.begin_for(None, secure)
    }

    /// Starts a round trip that binds a provider account to `account`, the signed-in user (S-OIDC-8).
    ///
    /// # Errors
    /// As [`Sso::begin`]; also [`OidcError::Config`] if `account` is empty.
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn begin_link(&self, account: &str, secure: bool) -> Result<SsoBegin, OidcError> {
        self.begin_for(Some(account), secure)
    }

    fn begin_for(&self, link: Option<&str>, secure: bool) -> Result<SsoBegin, OidcError> {
        let (authorization, _) = self.endpoints()?;
        let OidcStart { url, binding } = self.oidc.start_at(&authorization, link)?;
        Ok(SsoBegin { url, cookie: session_cookie(&self.cookie, &binding, secure, OIDC_STATE_TTL) })
    }

    /// Handles the callback (S-OIDC-4, S-OIDC-5): checks state and binding, trades the code at the token
    /// endpoint and checks the ID token. `query` is the query of the request address, without the "?". The
    /// errors are listed at [`OidcError`].
    pub fn finish(&self, query: &str, headers: &HeaderMap, secure: bool) -> SsoFinish {
        SsoFinish {
            clear_cookie: session_cookie(&self.cookie, "", secure, Duration::ZERO),
            result: self.finish_with(query, read_cookie(headers, &self.cookie).unwrap_or_default()),
        }
    }

    fn finish_with(&self, query: &str, binding: &str) -> Result<SsoOutcome, OidcError> {
        let callback = self.oidc.callback(query, binding)?;
        let mut form = self.oidc.token_form(&callback);
        if !self.config.client_secret.is_empty() {
            let secret = [("client_secret", &self.config.client_secret)]; // client_secret_post
            form = form_urlencoded::Serializer::new(form).extend_pairs(secret).finish();
        }
        let token_endpoint = lock(&self.found).endpoints.clone().map(|(_, token)| token);
        let url = token_endpoint.ok_or_else(|| OidcError::Token("no discovery document".to_owned()))?;
        let answer = self.ask(Method::POST, url, Some(form)).map_err(OidcError::Token)?;
        let claims = self.oidc.check_id_token(&id_token_from(&answer)?, &callback)?;
        Ok(match callback.link {
            None => SsoOutcome::SignIn(claims),
            Some(account) => SsoOutcome::Link { account, claims },
        })
    }
}
