//! A small stand-in for Google's sign-in, token and calendar addresses, with invented data, for
//! tests and trials. Only in test builds.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::BASE64URL_NOPAD;
use serde_json::{Value, json};

use crate::fake::password;
use crate::google::SCOPES;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Mode {
    #[default]
    Normal,
    /// Answers that are not JSON.
    Garbage,
    /// Error 500.
    Broken,
    /// Error 500 once this many lists of events were answered.
    BrokenAfter(usize),
    /// "Too many requests", as 429.
    Busy,
    /// "Too many requests", as 403.
    RateLimited,
    /// The Calendar API is not switched on.
    ApiOff,
    /// Every address answers with a redirect there.
    Redirect(String),
}

/// What the person does on the sign-in page.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Consent {
    #[default]
    Yes,
    No,
    /// Only the list of calendars is ticked.
    OnlyOnePermission,
}

#[derive(Debug, Clone)]
pub struct Logged {
    pub method: String,
    pub path: String,
    /// The query or the form, decoded.
    pub fields: BTreeMap<String, String>,
    pub bearer: bool,
}

#[derive(Default, Clone)]
struct Calendar {
    name: String,
    /// By event ID: the version it was last written in, and the event.
    events: BTreeMap<String, (u64, Value)>,
}

#[derive(Default)]
struct User {
    calendars: BTreeMap<String, Calendar>,
}

struct Code {
    address: String,
    challenge: String,
    redirect: String,
}

#[derive(Default)]
struct State {
    client: (String, String),
    users: BTreeMap<String, User>,
    signs_in_as: String,
    /// Accounts that sign in one after the other, for trials.
    turns: Vec<String>,
    consent: Consent,
    codes: BTreeMap<String, Code>,
    /// Refresh token: whose, and with which permissions.
    grants: BTreeMap<String, (String, String)>,
    access: BTreeMap<String, String>,
    mode: Mode,
    /// The next request to the calendar API is answered this much later.
    slow: Option<std::time::Duration>,
    log: Vec<Logged>,
    version: u64,
    /// Markers older than this are too old.
    oldest: u64,
    lists: usize,
    page: usize,
}

#[derive(Clone)]
pub struct Fake {
    state: Arc<Mutex<State>>,
    url: String,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fake {
    pub fn start() -> Self {
        Self::listen("127.0.0.1:0")
    }

    pub fn listen(address: &str) -> Self {
        let listener = TcpListener::bind(address).expect("a port for the fake server");
        let url = format!("http://{}", listener.local_addr().expect("its address"));
        let state = Arc::<Mutex<State>>::default();
        {
            let mut state = lock(&state);
            state.client = (password(), password());
            state.page = 100;
        }
        let served = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = served.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        Self { state, url }
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// The client ID and secret the sign-in takes, new at every start.
    pub fn client(&self) -> (String, String) {
        lock(&self.state).client.clone()
    }

    pub fn set_client(&self, id: &str, secret: &str) {
        lock(&self.state).client = (id.to_owned(), secret.to_owned());
    }

    /// An account with its primary calendar. The last one made is the one that signs in.
    pub fn account(&self, address: &str) {
        let mut state = lock(&self.state);
        state.signs_in_as = address.to_owned();
        let user = state.users.entry(address.to_owned()).or_default();
        user.calendars.entry(address.to_owned()).or_default().name = address.to_owned();
    }

    pub fn signs_in_as(&self, address: &str) {
        lock(&self.state).signs_in_as = address.to_owned();
    }

    /// Each sign-in from now on is the next of these accounts.
    pub fn takes_turns(&self, addresses: &[&str]) {
        lock(&self.state).turns = addresses.iter().map(|a| (*a).to_owned()).collect();
    }

    pub fn consent(&self, consent: Consent) {
        lock(&self.state).consent = consent;
    }

    pub fn calendar(&self, address: &str, id: &str, name: &str) {
        let mut state = lock(&self.state);
        let user = state.users.entry(address.to_owned()).or_default();
        user.calendars.entry(id.to_owned()).or_default().name = name.to_owned();
    }

    pub fn drop_calendar(&self, address: &str, id: &str) {
        if let Some(user) = lock(&self.state).users.get_mut(address) {
            user.calendars.remove(id);
        }
    }

    /// Writes an event; `event` needs an `id`.
    pub fn put(&self, address: &str, calendar: &str, mut event: Value) {
        let mut state = lock(&self.state);
        state.version += 1;
        let version = state.version;
        let id = event["id"].as_str().expect("an id").to_owned();
        event["etag"] = json!(format!("\"{version}\""));
        if event.get("status").is_none() {
            event["status"] = json!("confirmed");
        }
        if let Some(calendar) = state
            .users
            .get_mut(address)
            .and_then(|user| user.calendars.get_mut(calendar))
        {
            calendar.events.insert(id, (version, event));
        }
    }

    /// Deletes an event, as Google does: it stays in changed lists as cancelled.
    pub fn delete(&self, address: &str, calendar: &str, id: &str) {
        self.put(address, calendar, json!({"id": id, "status": "cancelled"}));
    }

    /// Every refresh token of the account stops working.
    pub fn revoke(&self, address: &str) {
        let mut state = lock(&self.state);
        state.grants.retain(|_, (whose, _)| whose != address);
        state.access.retain(|_, whose| whose != address);
    }

    /// The person took back one of the two permissions: refreshes name only the other.
    pub fn narrow(&self, address: &str) {
        for (whose, scope) in lock(&self.state).grants.values_mut() {
            if whose == address {
                SCOPES[0].clone_into(scope);
            }
        }
    }

    /// Markers handed out so far are too old from now on.
    pub fn forget_markers(&self) {
        let mut state = lock(&self.state);
        state.version += 1;
        state.oldest = state.version;
    }

    /// Events on one page.
    pub fn page_size(&self, size: usize) {
        lock(&self.state).page = size.max(1);
    }

    pub fn mode(&self, mode: Mode) {
        let mut state = lock(&self.state);
        state.mode = mode;
        state.lists = 0;
    }

    pub fn log(&self) -> Vec<Logged> {
        lock(&self.state).log.clone()
    }

    pub fn clear_log(&self) {
        lock(&self.state).log.clear();
    }

    /// The next request to the calendar API, and only that one, is answered late.
    pub fn slow_once(&self, wait: std::time::Duration) {
        lock(&self.state).slow = Some(wait);
    }

    /// The secrets the fake handed out, so that a test can look for them where they must not be.
    pub fn issued(&self) -> Vec<String> {
        let state = lock(&self.state);
        state
            .grants
            .keys()
            .chain(state.access.keys())
            .cloned()
            .collect()
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|p| std::str::from_utf8(p).ok())
            .and_then(|p| u8::from_str_radix(p, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(if bytes[at] == b'+' { b' ' } else { bytes[at] });
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn fields(text: &str) -> BTreeMap<String, String> {
    text.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (decode(name), decode(value)))
        .collect()
}

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    bearer: Option<String>,
    form: BTreeMap<String, String>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, target) = (words.next()?.to_owned(), words.next()?.to_owned());
    let (mut bearer, mut length) = (None, 0);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let Some((name, value)) = header.trim_end().split_once(':') else {
            break;
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => bearer = value.strip_prefix("Bearer ").map(str::to_owned),
            "content-length" => length = value.parse().ok()?,
            _ => {}
        }
    }
    let mut body = vec![0; length.min(1 << 20)];
    reader.read_exact(&mut body).ok()?;
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    Some(Request {
        method,
        path: path.to_owned(),
        query: fields(query),
        bearer,
        form: fields(&String::from_utf8(body).ok()?),
    })
}

/// The status line, one more header and the body.
type Reply = (&'static str, String, String);

fn ok(body: Value) -> Reply {
    ("200 OK", String::new(), body.to_string())
}

fn failed(status: &'static str, reason: &str) -> Reply {
    (
        status,
        String::new(),
        json!({"error": {"errors": [{"reason": reason}]}}).to_string(),
    )
}

fn token_error(error: &str) -> Reply {
    (
        "400 Bad Request",
        String::new(),
        json!({"error": error}).to_string(),
    )
}

/// The sign-in page: it answers at once with what the person was set to do.
fn sign_in_page(state: &mut State, request: &Request) -> Reply {
    let get = |name: &str| request.query.get(name).cloned().unwrap_or_default();
    let redirect = get("redirect_uri");
    if get("client_id") != state.client.0
        || !redirect.starts_with("http://127.0.0.1:")
        || get("code_challenge_method") != "S256"
        || get("response_type") != "code"
    {
        return failed("400 Bad Request", "invalid_request");
    }
    if !state.turns.is_empty() {
        let next = state.turns.remove(0);
        state.signs_in_as.clone_from(&next);
        state.turns.push(next);
    }
    let back = if state.consent == Consent::No {
        format!("{redirect}/?error=access_denied&state={}", get("state"))
    } else {
        let code = password();
        state.codes.insert(
            code.clone(),
            Code {
                address: state.signs_in_as.clone(),
                challenge: get("code_challenge"),
                redirect: redirect.clone(),
            },
        );
        format!("{redirect}/?code={code}&state={}", get("state"))
    };
    ("302 Found", format!("Location: {back}\r\n"), String::new())
}

fn tokens(state: &mut State, request: &Request) -> Reply {
    let get = |name: &str| request.form.get(name).cloned().unwrap_or_default();
    if (get("client_id"), get("client_secret")) != state.client {
        return (
            "401 Unauthorized",
            String::new(),
            json!({"error": "invalid_client"}).to_string(),
        );
    }
    let access = format!("at-{}", password());
    match get("grant_type").as_str() {
        "authorization_code" => {
            let Some(code) = state.codes.remove(&get("code")) else {
                return token_error("invalid_grant");
            };
            let proof = digest(&SHA256, get("code_verifier").as_bytes());
            if BASE64URL_NOPAD.encode(proof.as_ref()) != code.challenge
                || get("redirect_uri") != code.redirect
            {
                return token_error("invalid_grant");
            }
            let scope = match state.consent {
                Consent::OnlyOnePermission => SCOPES[0].to_owned(),
                _ => SCOPES.join(" "),
            };
            let refresh = format!("rt-{}", password());
            state
                .grants
                .insert(refresh.clone(), (code.address.clone(), scope.clone()));
            state.access.insert(access.clone(), code.address);
            ok(
                json!({"access_token": access, "refresh_token": refresh, "scope": scope,
                      "expires_in": 3599, "token_type": "Bearer"}),
            )
        }
        "refresh_token" => {
            let Some((address, scope)) = state.grants.get(&get("refresh_token")).cloned() else {
                return token_error("invalid_grant");
            };
            state.access.insert(access.clone(), address);
            ok(json!({"access_token": access, "scope": scope,
                      "expires_in": 3599, "token_type": "Bearer"}))
        }
        _ => token_error("unsupported_grant_type"),
    }
}

/// `items`, one page of them, with what comes after.
fn paged(state: &State, request: &Request, items: Vec<Value>, end: Option<String>) -> Value {
    let from = request
        .query
        .get("pageToken")
        .and_then(|t| t.parse::<usize>().ok())
        .unwrap_or(0);
    let until = (from + state.page).min(items.len());
    let mut body = json!({"items": items.get(from..until).unwrap_or_default()});
    if until < items.len() {
        body["nextPageToken"] = json!(until.to_string());
    } else if let Some(end) = end {
        body["nextSyncToken"] = json!(end);
    }
    body
}

fn api(state: &mut State, request: &Request) -> Reply {
    let Some(address) = request
        .bearer
        .as_ref()
        .and_then(|token| state.access.get(token))
        .cloned()
    else {
        return failed("401 Unauthorized", "authError");
    };
    let Some(user) = state.users.get(&address) else {
        return failed("404 Not Found", "notFound");
    };
    if request.path == "/calendar/v3/users/me/calendarList" {
        let items = user
            .calendars
            .iter()
            .map(|(id, calendar)| {
                json!({"id": id, "summary": calendar.name, "accessRole": "owner",
                       "primary": *id == address})
            })
            .collect();
        return ok(paged(state, request, items, None));
    }
    let calendar = request
        .path
        .strip_prefix("/calendar/v3/calendars/")
        .and_then(|rest| rest.strip_suffix("/events"))
        .and_then(|id| user.calendars.get(&decode(id)));
    let Some(calendar) = calendar else {
        return failed("404 Not Found", "notFound");
    };
    let since = request
        .query
        .get("syncToken")
        .map(|t| t.trim_start_matches('s').parse::<u64>().unwrap_or(0));
    if since.is_some_and(|since| since < state.oldest) {
        return failed("410 Gone", "fullSyncRequired");
    }
    let items = calendar
        .events
        .values()
        .filter(|(version, _)| since.is_none_or(|since| *version > since))
        .map(|(_, event)| event.clone())
        .collect();
    ok(paged(
        state,
        request,
        items,
        Some(format!("s{}", state.version)),
    ))
}

fn answer(state: &mut State, request: &Request) -> Reply {
    let listing = request.path.ends_with("/events");
    match state.mode.clone() {
        Mode::Garbage => return ("200 OK", String::new(), "<html>oops".to_owned()),
        Mode::Broken => return failed("500 Internal Server Error", "backendError"),
        Mode::BrokenAfter(n) if listing && state.lists >= n => {
            return failed("500 Internal Server Error", "backendError");
        }
        Mode::Busy => return failed("429 Too Many Requests", "rateLimitExceeded"),
        Mode::RateLimited => return failed("403 Forbidden", "userRateLimitExceeded"),
        Mode::ApiOff => return failed("403 Forbidden", "accessNotConfigured"),
        Mode::Redirect(to) => {
            return ("302 Found", format!("Location: {to}\r\n"), String::new());
        }
        _ => {}
    }
    state.lists += usize::from(listing);
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/auth") => sign_in_page(state, request),
        ("POST", "/token") => tokens(state, request),
        ("GET", _) => api(state, request),
        _ => failed("405 Method Not Allowed", "methodNotAllowed"),
    }
}

fn serve(mut stream: TcpStream, state: &Mutex<State>) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let slow = request
        .bearer
        .as_ref()
        .and_then(|_| lock(state).slow.take());
    if let Some(wait) = slow {
        std::thread::sleep(wait);
    }
    let (status, header, body) = {
        let mut state = lock(state);
        let fields = if request.method == "POST" {
            request.form.clone()
        } else {
            request.query.clone()
        };
        state.log.push(Logged {
            method: request.method.clone(),
            path: request.path.clone(),
            fields,
            bearer: request.bearer.is_some(),
        });
        answer(&mut state, &request)
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}
