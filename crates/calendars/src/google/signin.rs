//! Signing in at Google in the person's own browser (OAuth for desktop apps): authorization code
//! with PKCE, a `state` used once, and a listener on this computer only, for as long as one
//! sign-in runs.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::BASE64URL_NOPAD;

use super::{Credentials, Endpoints, Error, SCOPES, account, api, encode, token};
use crate::fetch::Fetched;

const CONNECTION_LIMIT: Duration = Duration::from_secs(5);
const HEAD_LIMIT: usize = 16 * 1024;
const AT_ONCE: usize = 16;

/// A finished sign-in.
pub struct Signed {
    pub credentials: Credentials,
    pub address: String,
    pub calendars: Vec<Fetched>,
}

/// A running sign-in. Dropping it does not stop it; [`SignIn::cancel`] does.
pub struct SignIn {
    /// Where the person signs in. It goes to their browser.
    pub url: String,
    stop: Arc<AtomicBool>,
}

impl SignIn {
    /// Ends the sign-in: the listener closes and nothing is reported.
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn random() -> String {
    let mut bytes = [0; 32];
    aws_lc_rs::rand::fill(&mut bytes).expect("the operating system gives no random bytes");
    BASE64URL_NOPAD.encode(&bytes)
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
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

/// The query of `GET /?…`, or nothing for anything else.
fn query(stream: &mut TcpStream) -> Option<Vec<(String, String)>> {
    let started = Instant::now();
    let mut head = Vec::new();
    let mut some = [0; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut some).ok().filter(|n| *n > 0)?;
        head.extend_from_slice(&some[..read]);
        if head.len() > HEAD_LIMIT || started.elapsed() > CONNECTION_LIMIT {
            return None;
        }
    }
    let line = std::str::from_utf8(head.split(|b| *b == b'\r').next()?).ok()?;
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let query = path.strip_prefix("/?")?;
    Some(
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| (decode(name), decode(value)))
            .collect(),
    )
}

/// A small page for the person's browser.
fn answer(mut stream: TcpStream, status: &str, title: &str, words: &str) {
    let safe = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let page = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>ToDo-Hub</title><style>:root{{color-scheme:light dark}}body{{font-family:-apple-system,\"Segoe UI\",Roboto,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem}}</style></head><body><h1>{}</h1><p>{}</p></body></html>",
        safe(title),
        safe(words)
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
}

struct Flow {
    endpoints: Endpoints,
    client_id: String,
    client_secret: String,
    verifier: String,
    redirect: String,
}

impl Flow {
    /// What the code is worth: the access, checked and used once.
    fn finish(&self, code: &str) -> Result<Signed, Error> {
        let tokens = token(
            &self.endpoints,
            &[
                ("grant_type", "authorization_code"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("code", code),
                ("code_verifier", &self.verifier),
                ("redirect_uri", &self.redirect),
            ],
        )?;
        if !tokens.has_both() {
            return Err(Error::Permission);
        }
        let refresh_token = tokens.refresh.ok_or(Error::Answer)?;
        let (address, calendars) = account(&api(&self.endpoints, tokens.access))?;
        Ok(Signed {
            credentials: Credentials {
                client_id: self.client_id.clone(),
                client_secret: self.client_secret.clone(),
                refresh_token,
            },
            address,
            calendars,
        })
    }
}

/// Starts a sign-in. `done` hears once how it ended, unless it is cancelled; what it returns is
/// shown in the browser as the reason it did not work, if so.
pub fn sign_in(
    endpoints: &Endpoints,
    client_id: &str,
    client_secret: &str,
    limit: Duration,
    done: impl FnOnce(Result<Signed, Error>) -> Result<(), String> + Send + 'static,
) -> std::io::Result<SignIn> {
    // A port the system picks, on this computer only.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let redirect = format!("http://{}", listener.local_addr()?);
    let (state, verifier) = (random(), random());
    let challenge = BASE64URL_NOPAD.encode(digest(&SHA256, verifier.as_bytes()).as_ref());
    let asked = [
        ("client_id", client_id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", &SCOPES.join(" ")),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        // Lets a second account be picked, and always gives a refresh token.
        ("prompt", "consent select_account"),
    ]
    .iter()
    .map(|(name, value)| format!("{name}={}", encode(value)))
    .collect::<Vec<_>>()
    .join("&");
    let url = format!("{}?{asked}", endpoints.auth);
    let flow = Flow {
        endpoints: endpoints.clone(),
        client_id: client_id.to_owned(),
        client_secret: client_secret.to_owned(),
        verifier,
        redirect,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::spawn(move || listen(listener, &flow, &state, limit, &stopped, done));
    Ok(SignIn { url, stop })
}

fn listen(
    listener: TcpListener,
    flow: &Flow,
    state: &str,
    limit: Duration,
    stop: &AtomicBool,
    done: impl FnOnce(Result<Signed, Error>) -> Result<(), String>,
) {
    let until = Instant::now() + limit;
    // Each connection is read on a thread of its own: a browser opens some it never uses.
    let (asked, answers) = mpsc::channel::<(TcpStream, Vec<(String, String)>)>();
    let reading = Arc::new(());
    let came_back = loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if Instant::now() >= until {
            break None;
        }
        match listener.accept() {
            Ok((mut stream, _)) if Arc::strong_count(&reading) <= AT_ONCE => {
                let asked = asked.clone();
                let reading = reading.clone();
                std::thread::spawn(move || {
                    let _reading = reading;
                    let ready = stream.set_nonblocking(false).is_ok()
                        && stream.set_read_timeout(Some(CONNECTION_LIMIT)).is_ok()
                        && stream.set_write_timeout(Some(CONNECTION_LIMIT)).is_ok();
                    match ready.then(|| query(&mut stream)).flatten() {
                        Some(query) => drop(asked.send((stream, query))),
                        None => answer(stream, "404 Not Found", "Not here", "Nothing to see."),
                    }
                });
                continue;
            }
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
        let Ok((stream, query)) = answers.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let value = |name: &str| {
            query
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        // Another state is not from this sign-in: it is turned away and the wait goes on.
        if value("state").as_deref() != Some(state) {
            answer(
                stream,
                "400 Bad Request",
                "That did not work",
                "This answer does not belong to the sign-in that is waiting. Nothing was saved.",
            );
            continue;
        }
        break Some((stream, value("code"), value("error")));
    };
    // Closed before the code is used: one answer only.
    drop(listener);
    let Some((stream, code, error)) = came_back else {
        let _ = done(Err(Error::TooLate));
        return;
    };
    let signed = match (code, error) {
        (_, Some(error)) if error == "access_denied" => Err(Error::Refused),
        (Some(code), None) => flow.finish(&code),
        _ => Err(Error::Answer),
    };
    if stop.load(Ordering::SeqCst) {
        answer(
            stream,
            "200 OK",
            "Cancelled",
            "The sign-in was cancelled in ToDo-Hub.",
        );
        return;
    }
    let failed = signed.as_ref().err().copied();
    match (failed, done(signed)) {
        (None, Ok(())) => answer(
            stream,
            "200 OK",
            "Signed in",
            "Close this page and go back to ToDo-Hub.",
        ),
        (Some(Error::Refused), _) => answer(
            stream,
            "200 OK",
            "Not signed in",
            &Error::Refused.to_string(),
        ),
        (Some(error), _) => answer(stream, "200 OK", "That did not work", &error.to_string()),
        (None, Err(words)) => answer(stream, "200 OK", "That did not work", &words),
    }
}
