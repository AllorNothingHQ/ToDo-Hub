//! Google Calendar, read only. The calendar API gets `GET` requests and nothing else; the only
//! `POST` goes to Google's token address. No redirect is followed. See docs/calendars.md.

mod events;
mod signin;

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use http::Uri;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fetch::{Event, Fetched, Found, Known, MAX_CALENDARS, Read};
#[cfg(feature = "test-server")]
use crate::rules::origin;

pub use signin::{SignIn, Signed, sign_in};

/// The permissions asked for: the list of calendars and their events, both read only.
pub const SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
    "https://www.googleapis.com/auth/calendar.events.readonly",
];

const AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const API: &str = "https://www.googleapis.com/calendar/v3";
const HOSTS: [&str; 2] = ["oauth2.googleapis.com", "www.googleapis.com"];
const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const ANSWER_LIMIT: u64 = 16 * 1024 * 1024;
/// Events asked for at once.
const PAGE: &str = "2500";
/// Pages of one list, at most.
const MAX_PAGES: usize = 200;
/// Events one look reads, at most, and what is kept of them.
const MAX_ITEMS: usize = 40_000;
const MAX_BYTES: usize = 12 * 1024 * 1024;
const MAX_ID: usize = 1000;
const NAME_LIMIT: usize = 100;
/// What is asked of each event. Descriptions, guests and attachments are not.
const FIELDS: &str = "items(id,iCalUID,etag,status,eventType,summary,location,htmlLink,start,end,recurrence,recurringEventId,originalStartTime,attendees(self,responseStatus)),nextPageToken,nextSyncToken";

/// Where Google is. Only a test build can be pointed elsewhere.
#[derive(Debug, Clone)]
pub struct Endpoints {
    auth: String,
    token: String,
    api: String,
    #[cfg(feature = "test-server")]
    test: Option<String>,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: AUTH.to_owned(),
            token: TOKEN.to_owned(),
            api: API.to_owned(),
            #[cfg(feature = "test-server")]
            test: None,
        }
    }
}

impl Endpoints {
    /// One test server instead of Google.
    #[cfg(feature = "test-server")]
    pub fn test(url: &str) -> Self {
        let base = url.trim_end_matches('/');
        Self {
            auth: format!("{base}/auth"),
            token: format!("{base}/token"),
            api: format!("{base}/calendar/v3"),
            test: base.parse::<Uri>().ok().and_then(|uri| origin(&uri)),
        }
    }

    /// Google. A test build takes another server from `TODOHUB_TEST_GOOGLE_URL`.
    pub fn from_env() -> Self {
        #[cfg(feature = "test-server")]
        if let Ok(url) = std::env::var("TODOHUB_TEST_GOOGLE_URL")
            && !url.trim().is_empty()
        {
            return Self::test(url.trim());
        }
        Self::default()
    }

    /// Whether this address may get a secret.
    pub fn allows(&self, address: &str) -> bool {
        let Ok(uri) = address.parse::<Uri>() else {
            return false;
        };
        let Some(authority) = uri.authority() else {
            return false;
        };
        if authority.as_str().contains('@') {
            return false;
        }
        #[cfg(feature = "test-server")]
        if let Some(test) = &self.test {
            return origin(&uri).as_ref() == Some(test);
        }
        uri.scheme_str() == Some("https")
            && HOSTS.contains(&authority.host())
            && matches!(authority.port_u16(), None | Some(443))
    }
}

/// What one linked account needs. Kept sealed; never shown.
#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials(hidden)")
    }
}

/// Why something did not work, in words for the person. Holds no address and no secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The access was taken back or ran out.
    SignInAgain,
    /// Google does not know the client ID and secret.
    Client,
    /// The Calendar API is not switched on for the project.
    ApiOff,
    /// Too many requests; the number is the wait Google asked for, in seconds.
    Busy(u32),
    Unreachable,
    Status(u16),
    Answer,
    Redirected,
    TooLarge,
    /// One of the two permissions was not given.
    Permission,
    /// The person said no at Google.
    Refused,
    /// Nobody finished the sign-in in time.
    TooLate,
}

impl Error {
    /// Whether trying again is useless until the person does something.
    pub fn needs_person(self) -> bool {
        matches!(self, Self::SignInAgain | Self::Client | Self::Permission)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SignInAgain => {
                "Google no longer accepts this sign-in. Sign in again with the Windows app."
            }
            Self::Client => {
                "Google does not accept the client ID and client secret. Check them and sign in again."
            }
            Self::ApiOff => {
                "The Google Calendar API is not switched on in your Google project. Switch it on there."
            }
            Self::Busy(_) => "Google asks to wait. ToDo-Hub tries again later.",
            Self::Unreachable => "Google cannot be reached. ToDo-Hub tries again later.",
            Self::Status(code) => {
                return write!(f, "Google answered with error {code}. ToDo-Hub tries again later.");
            }
            Self::Answer => "Google's answer could not be read. ToDo-Hub tries again later.",
            Self::Redirected => {
                "Google's address pointed somewhere else. Nothing was sent there."
            }
            Self::TooLarge => "The calendars are larger than ToDo-Hub reads. Nothing was removed.",
            Self::Permission => {
                "Google did not give both permissions. Sign in again and leave both boxes ticked."
            }
            Self::Refused => "The sign-in was cancelled at Google. Nothing was saved.",
            Self::TooLate => "The sign-in was not finished in time. Start it again.",
        })
    }
}

impl std::error::Error for Error {}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .proxy(None)
        .timeout_global(Some(REQUEST_LIMIT))
        .user_agent("ToDo-Hub")
        .build()
        .into()
}

fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

/// The `reason` words of an error answer, in both shapes Google uses.
fn reasons(body: &Value) -> Vec<String> {
    let error = &body["error"];
    ["errors", "details"]
        .iter()
        .filter_map(|list| error[*list].as_array())
        .flatten()
        .filter_map(|item| text(item, "reason"))
        .map(str::to_owned)
        .collect()
}

/// What an answer that is not 200 means.
fn refusal(status: u16, retry_after: u32, body: &Value) -> Error {
    let has = |words: &[&str]| reasons(body).iter().any(|r| words.contains(&r.as_str()));
    match status {
        300..=399 => Error::Redirected,
        429 => Error::Busy(retry_after),
        403 if has(&[
            "rateLimitExceeded",
            "userRateLimitExceeded",
            "quotaExceeded",
            "dailyLimitExceeded",
            "RATE_LIMIT_EXCEEDED",
        ]) =>
        {
            Error::Busy(retry_after)
        }
        403 if has(&["accessNotConfigured", "SERVICE_DISABLED"]) => Error::ApiOff,
        401 => Error::SignInAgain,
        403 if has(&["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"]) => {
            Error::Permission
        }
        code => Error::Status(code),
    }
}

fn retry_after(response: &http::Response<ureq::Body>) -> u32 {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

fn body(response: &mut http::Response<ureq::Body>) -> Result<Value, Error> {
    let text = response
        .body_mut()
        .with_config()
        .limit(ANSWER_LIMIT)
        .read_to_string()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => Error::TooLarge,
            _ => Error::Answer,
        })?;
    serde_json::from_str(&text).map_err(|_| Error::Answer)
}

/// The answer of the token address.
struct Tokens {
    access: String,
    refresh: Option<String>,
    scope: Option<String>,
}

impl Tokens {
    fn has_both(&self) -> bool {
        self.scope
            .as_deref()
            .is_some_and(|scope| SCOPES.iter().all(|s| scope.split(' ').any(|g| g == *s)))
    }
}

/// The one `POST` there is: to the token address, for a sign-in or a fresh access token.
fn token(endpoints: &Endpoints, form: &[(&str, &str)]) -> Result<Tokens, Error> {
    if !endpoints.allows(&endpoints.token) {
        return Err(Error::Redirected);
    }
    let mut response = agent()
        .post(&endpoints.token)
        .send_form(form.iter().copied())
        .map_err(|_| Error::Unreachable)?;
    let status = response.status().as_u16();
    if status != 200 {
        let wait = retry_after(&response);
        let answer = body(&mut response).unwrap_or_default();
        return Err(match text(&answer, "error") {
            Some("invalid_grant") => Error::SignInAgain,
            Some("invalid_client" | "deleted_client" | "unauthorized_client") => Error::Client,
            _ => match refusal(status, wait, &answer) {
                Error::SignInAgain => Error::Client,
                other => other,
            },
        });
    }
    let answer = body(&mut response)?;
    Ok(Tokens {
        access: text(&answer, "access_token")
            .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or(Error::Answer)?
            .to_owned(),
        refresh: text(&answer, "refresh_token").map(str::to_owned),
        scope: text(&answer, "scope").map(str::to_owned),
    })
}

/// Percent encoding for a part of a path or a query.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The calendar API with one access token.
struct Api<'a> {
    endpoints: &'a Endpoints,
    agent: ureq::Agent,
    access: String,
}

impl Api<'_> {
    fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Error> {
        let query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{name}={}", encode(value)))
            .collect();
        let address = format!("{}{path}?{}", self.endpoints.api, query.join("&"));
        if !self.endpoints.allows(&address) {
            return Err(Error::Redirected);
        }
        let mut response = self
            .agent
            .get(&address)
            .header("Authorization", format!("Bearer {}", self.access))
            .call()
            .map_err(|_| Error::Unreachable)?;
        let status = response.status().as_u16();
        if status != 200 {
            let wait = retry_after(&response);
            let answer = body(&mut response).unwrap_or_default();
            return Err(refusal(status, wait, &answer));
        }
        body(&mut response)
    }
}

/// One calendar as the list names it.
struct Listed {
    id: String,
    name: String,
    primary: bool,
}

fn calendars(api: &Api<'_>) -> Result<Vec<Listed>, Error> {
    let mut found = Vec::new();
    let mut page: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![("maxResults", "250")];
        if let Some(page) = &page {
            query.push(("pageToken", page));
        }
        let answer = api.get("/users/me/calendarList", &query)?;
        // A list without its items is not a list: it would remove every calendar.
        let items = answer["items"].as_array().ok_or(Error::Answer)?;
        for item in items {
            let id = text(item, "id")
                .filter(|id| !id.is_empty() && id.len() <= MAX_ID)
                .ok_or(Error::Answer)?;
            let primary = item["primary"].as_bool().unwrap_or(false);
            // Free and busy times only: there is nothing to show.
            if text(item, "accessRole") == Some("freeBusyReader") {
                continue;
            }
            let name: String = text(item, "summaryOverride")
                .or_else(|| text(item, "summary"))
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(NAME_LIMIT)
                .collect();
            let name = name.trim();
            found.push(Listed {
                id: id.to_owned(),
                name: if name.is_empty() { "Calendar" } else { name }.to_owned(),
                primary,
            });
            if found.len() > MAX_CALENDARS {
                return Err(Error::TooLarge);
            }
        }
        page = text(&answer, "nextPageToken").map(str::to_owned);
        if page.is_none() {
            return Ok(found);
        }
    }
    Err(Error::TooLarge)
}

fn unread(listed: &Listed) -> Fetched {
    Fetched {
        href: listed.id.clone(),
        name: listed.name.clone(),
        marker: None,
        read: Read::Nothing,
        present: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    }
}

/// Every page of one calendar's events: all of them, or what changed since `since`.
fn pages(
    api: &Api<'_>,
    calendar: &str,
    since: Option<&str>,
    items: &mut usize,
) -> Result<(Vec<Value>, String), Error> {
    let path = format!("/calendars/{}/events", encode(calendar));
    let mut found = Vec::new();
    let mut page: Option<String> = None;
    for _ in 0..MAX_PAGES {
        // The same words on every request, as Google asks of an incremental list.
        let mut query = vec![
            ("singleEvents", "false"),
            ("showDeleted", "true"),
            ("maxAttendees", "1"),
            ("maxResults", PAGE),
            ("fields", FIELDS),
        ];
        if let Some(since) = since {
            query.push(("syncToken", since));
        }
        if let Some(page) = &page {
            query.push(("pageToken", page));
        }
        let mut answer = api.get(&path, &query)?;
        match answer["items"].take() {
            Value::Array(more) => {
                *items += more.len();
                if *items > MAX_ITEMS {
                    return Err(Error::TooLarge);
                }
                found.extend(more);
            }
            // Google leaves the field out when there is nothing.
            Value::Null => {}
            _ => return Err(Error::Answer),
        }
        page = text(&answer, "nextPageToken").map(str::to_owned);
        if page.is_none() {
            let marker = text(&answer, "nextSyncToken")
                .filter(|marker| marker.len() <= MAX_ID)
                .ok_or(Error::Answer)?;
            return Ok((found, marker.to_owned()));
        }
    }
    Err(Error::TooLarge)
}

/// One calendar, from its marker or from the start.
fn calendar_events(
    api: &Api<'_>,
    listed: &Listed,
    before: Option<&Known>,
    items: &mut usize,
) -> Result<Fetched, Error> {
    let mut since = before.and_then(|known| known.marker.as_deref());
    let answered = match pages(api, &listed.id, since, items) {
        // 410: the marker is too old.
        Err(Error::Status(410)) if since.is_some() => {
            since = None;
            pages(api, &listed.id, None, items)
        }
        other => other,
    };
    let mut fetched = unread(listed);
    let (found, marker) = match answered {
        Ok(found) => found,
        // Taken out of the list a moment ago, or not readable: the others go on.
        Err(Error::Status(403 | 404)) => return Ok(fetched),
        Err(error) => return Err(error),
    };
    fetched.marker = Some(marker);
    let empty = HashMap::new();
    let kept = match before {
        Some(known) if since.is_some() => &known.records,
        _ => &empty,
    };
    let series = events::assemble(&found, kept);
    fetched.removed = series.removed;
    fetched.read = if since.is_some() {
        Read::Changes
    } else {
        fetched.present = series.changed.iter().map(|e| e.href.clone()).collect();
        Read::All
    };
    fetched.changed = series.changed;
    Ok(fetched)
}

fn size(events: &[Event]) -> usize {
    events
        .iter()
        .filter_map(|event| event.record.as_ref())
        .filter_map(|record| serde_json::to_string(record).ok())
        .map(|json| json.len())
        .sum()
}

fn api<'a>(endpoints: &'a Endpoints, access: String) -> Api<'a> {
    Api {
        endpoints,
        agent: agent(),
        access,
    }
}

fn access(endpoints: &Endpoints, credentials: &Credentials) -> Result<Tokens, Error> {
    let tokens = token(
        endpoints,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", &credentials.client_id),
            ("client_secret", &credentials.client_secret),
            ("refresh_token", &credentials.refresh_token),
        ],
    )?;
    // A refresh that names what it is good for must name both.
    if tokens.scope.is_some() && !tokens.has_both() {
        return Err(Error::Permission);
    }
    Ok(tokens)
}

/// The account's address and its calendars, without events. Proves that the access works.
pub fn look(
    endpoints: &Endpoints,
    credentials: &Credentials,
) -> Result<(String, Vec<Fetched>), Error> {
    let tokens = access(endpoints, credentials)?;
    account(&api(endpoints, tokens.access))
}

fn account(api: &Api<'_>) -> Result<(String, Vec<Fetched>), Error> {
    let listed = calendars(api)?;
    // The primary calendar's ID is the account's address.
    let address = listed
        .iter()
        .find(|calendar| calendar.primary)
        .map(|calendar| calendar.id.clone())
        .filter(|id| id.len() <= 254 && id.contains('@') && !id.chars().any(char::is_control))
        .ok_or(Error::Answer)?;
    let calendars = listed
        .iter()
        .map(|listed| Fetched {
            read: Read::Part,
            ..unread(listed)
        })
        .collect();
    Ok((address, calendars))
}

/// What one look at an account gave.
pub struct Looked {
    pub found: Found<Error>,
    /// Google handed out a new refresh token: keep it instead.
    pub refresh_token: Option<String>,
}

/// Reads an account. A calendar counts only when it was read to its end.
pub fn fetch(
    endpoints: &Endpoints,
    credentials: &Credentials,
    known: &[Known],
) -> Result<Looked, Error> {
    let tokens = access(endpoints, credentials)?;
    let api = api(endpoints, tokens.access);
    let listed = calendars(&api)?;
    let mut result = Vec::new();
    let mut stopped = None;
    let (mut items, mut bytes) = (0, 0);
    for listed in &listed {
        let before = known.iter().find(|calendar| calendar.href == listed.id);
        let mut fetched = unread(listed);
        if stopped.is_none() {
            let read = calendar_events(&api, listed, before, &mut items).and_then(|fetched| {
                bytes += size(&fetched.changed);
                (bytes <= MAX_BYTES)
                    .then_some(fetched)
                    .ok_or(Error::TooLarge)
            });
            match read {
                Ok(read) => fetched = read,
                Err(error) => stopped = Some(error),
            }
        }
        result.push(fetched);
    }
    if let Some(error) = stopped
        && !result.iter().any(|calendar| calendar.read != Read::Nothing)
    {
        return Err(error);
    }
    Ok(Looked {
        found: Found {
            calendars: result,
            stopped,
        },
        refresh_token: tokens.refresh,
    })
}
