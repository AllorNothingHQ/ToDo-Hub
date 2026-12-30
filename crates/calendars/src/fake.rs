//! A small CalDAV server with invented data, for tests and trials. Only in test builds.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::dav::escape;

/// A password in the shape Apple gives them, new at every call, so that none is written down.
pub fn password() -> String {
    let random = RandomState::new();
    let groups: Vec<String> = (0..4u32)
        .map(|group| {
            let mut number = random.hash_one(group);
            (0..4)
                .map(|_| {
                    let letter = char::from(b'a' + (number % 26) as u8);
                    number /= 26;
                    letter
                })
                .collect()
        })
        .collect();
    groups.join("-")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Mode {
    #[default]
    Normal,
    /// Answers that are not XML.
    Garbage,
    /// XML nested very deeply.
    Deep,
    /// A valid answer with nothing in it.
    Empty,
    /// The list of calendars without one of them answered properly.
    CutCalendars,
    /// The list of calendars without its own folder.
    NoCalendars,
    /// The list of events with one of them answered with an error.
    CutEvents,
    /// Deep nesting that hides behind quotes and comments.
    DeepHidden,
    /// Error 500.
    Broken,
    /// Error 500 once this many reads of events were answered.
    BrokenAfter(usize),
    /// Sends every request to this address.
    Redirect(String),
    /// Says the calendars are on this other server.
    Elsewhere(String),
    /// The first address moved to another path on this server.
    Moved,
}

#[derive(Debug, Clone)]
pub struct Logged {
    pub method: String,
    pub path: String,
    pub authorization: bool,
}

#[derive(Default)]
struct Calendar {
    name: String,
    marker: u64,
    events: BTreeMap<String, (u64, String)>,
}

#[derive(Default)]
struct User {
    password: String,
    calendars: BTreeMap<String, Calendar>,
}

#[derive(Default)]
struct State {
    users: BTreeMap<String, User>,
    mode: Mode,
    log: Vec<Logged>,
    version: u64,
    /// Reads of events that were answered.
    reads: usize,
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
    /// On a free port of this computer.
    pub fn start() -> Self {
        Self::listen("127.0.0.1:0")
    }

    pub fn listen(address: &str) -> Self {
        let listener = TcpListener::bind(address).expect("a port for the fake server");
        let url = format!("http://{}", listener.local_addr().expect("its address"));
        let state = Arc::<Mutex<State>>::default();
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

    pub fn account(&self, address: &str, password: &str) {
        lock(&self.state)
            .users
            .entry(address.to_owned())
            .or_default()
            .password = password.to_owned();
    }

    pub fn calendar(&self, address: &str, id: &str, name: &str) {
        let mut state = lock(&self.state);
        let user = state.users.entry(address.to_owned()).or_default();
        user.calendars.entry(id.to_owned()).or_default().name = name.to_owned();
    }

    fn change(&self, address: &str, calendar: &str, edit: impl FnOnce(&mut Calendar, u64)) {
        let mut state = lock(&self.state);
        state.version += 1;
        let version = state.version;
        if let Some(calendar) = state
            .users
            .get_mut(address)
            .and_then(|user| user.calendars.get_mut(calendar))
        {
            calendar.marker = version;
            edit(calendar, version);
        }
    }

    pub fn put(&self, address: &str, calendar: &str, name: &str, data: &str) {
        self.change(address, calendar, |calendar, version| {
            calendar
                .events
                .insert(name.to_owned(), (version, data.to_owned()));
        });
    }

    pub fn remove(&self, address: &str, calendar: &str, name: &str) {
        self.change(address, calendar, |calendar, _| {
            calendar.events.remove(name);
        });
    }

    pub fn mode(&self, mode: Mode) {
        let mut state = lock(&self.state);
        state.mode = mode;
        state.reads = 0;
    }

    pub fn log(&self) -> Vec<Logged> {
        lock(&self.state).log.clone()
    }

    pub fn clear_log(&self) {
        lock(&self.state).log.clear();
    }
}

struct Request {
    method: String,
    path: String,
    host: String,
    authorization: Option<String>,
    body: String,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_owned(), words.next()?.to_owned());
    let (mut host, mut authorization, mut length) = (String::new(), None, 0);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let Some((name, value)) = header.trim_end().split_once(':') else {
            break;
        };
        let value = value.trim().to_owned();
        match name.to_ascii_lowercase().as_str() {
            "host" => host = value,
            "authorization" => authorization = Some(value),
            "content-length" => length = value.parse().ok()?,
            _ => {}
        }
    }
    let mut body = vec![0; length.min(1 << 20)];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path,
        host,
        authorization,
        body: String::from_utf8(body).ok()?,
    })
}

fn multistatus(responses: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:s="http://calendarserver.org/ns/">{responses}</multistatus>"#
    )
}

fn response(href: &str, props: &str) -> String {
    format!(
        "<response><href>{href}</href><propstat><prop>{props}</prop><status>HTTP/1.1 200 OK</status></propstat></response>"
    )
}

/// An item the server could not answer for.
fn failed(href: &str) -> String {
    format!(
        "<response><href>{href}</href><propstat><prop><getetag/><resourcetype/></prop><status>HTTP/1.1 500 Internal Server Error</status></propstat></response>"
    )
}

/// The status line, one more header and the body.
fn answer(state: &State, request: &Request) -> (&'static str, String, String) {
    let found = |body: String| ("207 Multi-Status", String::new(), body);
    let plain = |status: &'static str| (status, String::new(), String::new());
    match &state.mode {
        Mode::Garbage => return found("<html>oops".to_owned()),
        Mode::Deep => return found("<a>".repeat(100_000) + &"</a>".repeat(100_000)),
        Mode::Empty => return found(multistatus("")),
        Mode::DeepHidden => {
            return found(
                r#"<a x="/>"><!-- </a> --><?p </a> ?>"#.repeat(100_000) + &"</a>".repeat(100_000),
            );
        }
        Mode::Broken => return plain("500 Internal Server Error"),
        Mode::Redirect(to) => {
            return ("302 Found", format!("Location: {to}\r\n"), String::new());
        }
        Mode::Moved if request.path == "/" => {
            return (
                "301 Moved Permanently",
                "Location: /moved/\r\n".to_owned(),
                String::new(),
            );
        }
        _ => {}
    }
    let user = request
        .authorization
        .as_deref()
        .and_then(|value| value.strip_prefix("Basic "))
        .and_then(|value| data_encoding::BASE64.decode(value.as_bytes()).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| {
            let (name, password) = text.split_once(':')?;
            let user = state.users.get(name)?;
            (user.password == password).then_some(name.to_owned())
        });
    let Some(name) = user else {
        return plain("401 Unauthorized");
    };
    let number = state.users.keys().position(|u| *u == name).unwrap_or(0) + 1;
    let user = &state.users[&name];
    let home = format!("/u{number}/calendars/");
    let body = request.body.as_str();
    if body.contains("current-user-principal") {
        let props = format!(
            "<current-user-principal><href>/u{number}/principal/</href></current-user-principal>"
        );
        return found(multistatus(&response(&request.path, &props)));
    }
    if body.contains("calendar-home-set") {
        let host = match &state.mode {
            Mode::Elsewhere(other) => other.clone(),
            _ => format!("http://{}", request.host),
        };
        let props = format!("<c:calendar-home-set><href>{host}{home}</href></c:calendar-home-set>");
        return found(multistatus(&response(&request.path, &props)));
    }
    if request.path == home && state.mode == Mode::NoCalendars {
        return found(multistatus(""));
    }
    if request.path == home {
        let mut all = response(&home, "<resourcetype><collection/></resourcetype>");
        for (id, calendar) in &user.calendars {
            let props = format!(
                "<resourcetype><collection/><c:calendar/></resourcetype><displayname>{}</displayname><s:getctag>{}</s:getctag><c:supported-calendar-component-set><c:comp name=\"VEVENT\"/></c:supported-calendar-component-set>",
                escape(&calendar.name),
                calendar.marker
            );
            if state.mode == Mode::CutCalendars {
                all.push_str(&failed(&format!("{home}{id}/")));
            } else {
                all.push_str(&response(&format!("{home}{id}/"), &props));
            }
        }
        return found(multistatus(&all));
    }
    let Some(calendar) = request
        .path
        .strip_prefix(&home)
        .and_then(|rest| user.calendars.get(rest.trim_end_matches('/')))
    else {
        return plain("404 Not Found");
    };
    let mut all = String::new();
    if body.contains("calendar-multiget") {
        for part in body.split("<d:href>").skip(1) {
            let href = part.split("</d:href>").next().unwrap_or_default();
            let file = href.rsplit('/').next().unwrap_or_default();
            match calendar.events.get(file) {
                Some((version, data)) => all.push_str(&response(
                    href,
                    &format!(
                        "<getetag>\"{version}\"</getetag><c:calendar-data>{}</c:calendar-data>",
                        escape(data)
                    ),
                )),
                None => all.push_str(&format!(
                    "<response><href>{href}</href><status>HTTP/1.1 404 Not Found</status></response>"
                )),
            }
        }
    } else {
        for (file, (version, _)) in &calendar.events {
            if state.mode == Mode::CutEvents {
                all.push_str(&failed(&format!("{}{file}", request.path)));
                continue;
            }
            all.push_str(&response(
                &format!("{}{file}", request.path),
                &format!("<getetag>\"{version}\"</getetag>"),
            ));
        }
    }
    found(multistatus(&all))
}

fn serve(mut stream: TcpStream, state: &Mutex<State>) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let (status, header, body) = {
        let mut state = lock(state);
        state.log.push(Logged {
            method: request.method.clone(),
            path: request.path.clone(),
            authorization: request.authorization.is_some(),
        });
        let reading = request.body.contains("calendar-multiget");
        let answered = match state.mode {
            Mode::BrokenAfter(n) if reading && state.reads >= n => {
                ("500 Internal Server Error", String::new(), String::new())
            }
            _ => answer(&state, &request),
        };
        state.reads += usize::from(reading);
        answered
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{header}Content-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}
