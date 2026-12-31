//! A small browser for the tests: it keeps the cookie and posts like a browser on a LAN address.
// Each test file uses its own part of this.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use todo_hub_server::{App, Config, Desktop};
use todo_hub_store::Store;
use tower::ServiceExt;

pub const HOST: &str = "todo.test:20190";
pub const LAN: &str = "192.168.0.20:50000";
pub const PASSWORD: &str = "invented test words";

pub struct Answer {
    pub status: StatusCode,
    pub body: String,
    pub headers: axum::http::HeaderMap,
}

impl Answer {
    pub fn location(&self) -> &str {
        self.headers
            .get(header::LOCATION)
            .map_or("", |value| value.to_str().unwrap())
    }
}

pub struct Site {
    pub folder: tempfile::TempDir,
    pub app: Arc<App>,
    pub router: Router,
    codes: Arc<Mutex<Vec<String>>>,
}

impl Site {
    pub fn new() -> Self {
        Self::open(None)
    }

    pub fn open(desktop: Option<Desktop>) -> Self {
        Self::with_calendars(Default::default(), desktop)
    }

    /// The token of a PC that was connected now.
    pub async fn device_token(&self) -> String {
        let token = "th_invented-token-for-tests";
        self.store()
            .add_device("Test PC", &aon_signin::hash_token(token))
            .unwrap();
        token.to_owned()
    }

    pub fn with_calendars(calendars: todo_hub_calendars::Rules, desktop: Option<Desktop>) -> Self {
        Self::with(calendars, Default::default(), desktop)
    }

    pub fn with(
        calendars: todo_hub_calendars::Rules,
        google: todo_hub_calendars::google::Endpoints,
        desktop: Option<Desktop>,
    ) -> Self {
        Self::all(calendars, google, Default::default(), desktop)
    }

    pub fn with_mail(mail: todo_hub_mail::Rules, calendars: todo_hub_calendars::Rules) -> Self {
        Self::all(calendars, Default::default(), mail, None)
    }

    fn all(
        calendars: todo_hub_calendars::Rules,
        google: todo_hub_calendars::google::Endpoints,
        mail: todo_hub_mail::Rules,
        desktop: Option<Desktop>,
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let codes = Arc::new(Mutex::new(Vec::new()));
        let seen = codes.clone();
        let config = Config {
            data_dir: PathBuf::from(folder.path()),
            auth_username: "sample".into(),
            calendars,
            google,
            mail,
            ..Config::default()
        };
        let announce = move |code: &str| seen.lock().unwrap().push(code.to_owned());
        let app = match desktop {
            Some(desktop) => App::open_desktop(config, announce, desktop),
            None => App::open(config, announce),
        }
        .unwrap();
        Self {
            router: todo_hub_server::router(app.clone()),
            folder,
            app,
            codes,
        }
    }

    pub fn code(&self) -> String {
        self.codes
            .lock()
            .unwrap()
            .last()
            .expect("a setup code")
            .clone()
    }

    /// A second connection to the site's database.
    pub fn store(&self) -> Store {
        Store::open(&self.folder.path().join(todo_hub_server::DATABASE)).unwrap()
    }

    pub fn visitor(&self) -> Visitor<'_> {
        Visitor {
            site: self,
            cookie: String::new(),
            peer: LAN,
        }
    }

    /// A visitor who has claimed the account.
    pub async fn claimed(&self) -> Visitor<'_> {
        let mut visitor = self.visitor();
        let code = self.code();
        let answer = visitor
            .post(
                "/setup",
                &[
                    ("code", &code),
                    ("password", PASSWORD),
                    ("repeat", PASSWORD),
                ],
            )
            .await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.body);
        visitor
    }
}

pub struct Visitor<'a> {
    site: &'a Site,
    pub cookie: String,
    pub peer: &'static str,
}

pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl Visitor<'_> {
    pub async fn send(&mut self, request: axum::http::request::Builder, body: String) -> Answer {
        let peer: SocketAddr = self.peer.parse().unwrap();
        let mut request = request
            .header(header::HOST, HOST)
            .extension(ConnectInfo(peer));
        if !self.cookie.is_empty() {
            request = request.header(header::COOKIE, &self.cookie);
        }
        let answer = self
            .site
            .router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        if let Some(cookie) = answer.headers().get(header::SET_COOKIE) {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            self.cookie = if pair.ends_with('=') {
                String::new()
            } else {
                pair.to_owned()
            };
        }
        let status = answer.status();
        let headers = answer.headers().clone();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        Answer {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    pub async fn get(&mut self, path: &str) -> Answer {
        self.send(Request::get(path), String::new()).await
    }

    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let body = fields
            .iter()
            .map(|(name, value)| format!("{name}={}", encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let request = Request::post(path)
            .header(header::ORIGIN, format!("http://{HOST}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(request, body).await
    }
}

/// What the Windows app would do with its windows, noted down.
#[derive(Default)]
pub struct FakeShell {
    pub applied: Mutex<usize>,
    pub opened: Mutex<Vec<String>>,
    pub autostart: Mutex<bool>,
}

impl todo_hub_server::Shell for FakeShell {
    fn apply(&self) {
        *self.applied.lock().unwrap() += 1;
    }

    fn open(&self, path: &str) {
        self.opened.lock().unwrap().push(path.to_owned());
    }

    fn starts_with_windows(&self) -> bool {
        *self.autostart.lock().unwrap()
    }

    fn start_with_windows(&self, on: bool) -> Result<(), String> {
        *self.autostart.lock().unwrap() = on;
        Ok(())
    }
}
