//! A server and PCs for the tests.
// Each test file uses its own part of this.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jiff::civil::{Date, date};
use todo_hub_calendars::Rules;
use todo_hub_calendars::google::Endpoints;
use todo_hub_server::{App, Config, DATABASE, Link};
use todo_hub_store::Store;
use todo_hub_sync::{Client, TokenStore};

pub const TODAY: Date = date(2027, 1, 5);

/// Keeps a token in memory, where the app encrypts it into a file.
#[derive(Default, Clone)]
pub struct Memory(Arc<Mutex<Option<String>>>);

impl TokenStore for Memory {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn save(&self, token: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(token.to_owned());
        Ok(())
    }

    fn clear(&self) -> Result<(), String> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

pub struct Server {
    pub folder: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    pub address: SocketAddr,
    running: Option<tokio::task::JoinHandle<()>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    codes: Arc<Mutex<Vec<String>>>,
    pub cookie: String,
    calendars: Rules,
    google: Endpoints,
    mail: todo_hub_mail::Rules,
}

/// Invented for each run.
pub fn password() -> String {
    format!("invented {}", std::process::id()).repeat(2)
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into()
}

impl Server {
    pub fn new() -> Self {
        Self::with_calendars(Rules::default())
    }

    pub fn with_calendars(calendars: Rules) -> Self {
        Self::with(calendars, Endpoints::default(), Default::default())
    }

    pub fn with_mail(mail: todo_hub_mail::Rules) -> Self {
        Self::with(Rules::default(), Endpoints::default(), mail)
    }

    pub fn with_google(google: Endpoints) -> Self {
        Self::with(Rules::default(), google, Default::default())
    }

    fn with(calendars: Rules, google: Endpoints, mail: todo_hub_mail::Rules) -> Self {
        let mut server = Self {
            calendars,
            google,
            mail,
            folder: tempfile::tempdir().unwrap(),
            runtime: tokio::runtime::Runtime::new().unwrap(),
            address: "127.0.0.1:0".parse().unwrap(),
            running: None,
            stop: None,
            codes: Arc::default(),
            cookie: String::new(),
        };
        server.start();
        server.claim();
        server
    }

    /// Starts on the same port as before, with the same data.
    pub fn start(&mut self) {
        let config = Config {
            data_dir: PathBuf::from(self.folder.path()),
            auth_username: "sample".into(),
            calendars: self.calendars.clone(),
            google: self.google.clone(),
            mail: self.mail.clone(),
            ..Config::default()
        };
        let codes = self.codes.clone();
        let app = App::open(config, move |code| {
            codes.lock().unwrap().push(code.to_owned())
        })
        .unwrap();
        let listener = self
            .runtime
            .block_on(tokio::net::TcpListener::bind(self.address))
            .unwrap();
        self.address = listener.local_addr().unwrap();
        let service =
            todo_hub_server::router(app).into_make_service_with_connect_info::<SocketAddr>();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        self.stop = Some(stop);
        self.running = Some(self.runtime.spawn(async move {
            axum::serve(listener, service)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        }));
    }

    pub fn stop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.runtime.block_on(self.running.take().unwrap());
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> String {
        let mut answer = agent()
            .post(format!("{}{path}", self.url()))
            .header("Origin", self.url())
            .header("Cookie", &self.cookie)
            .send_form(fields.iter().copied())
            .unwrap();
        if let Some(cookie) = answer.headers().get("set-cookie") {
            self.cookie = cookie
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned();
        }
        answer.body_mut().read_to_string().unwrap()
    }

    pub fn get(&self, path: &str) -> String {
        agent()
            .get(format!("{}{path}", self.url()))
            .header("Cookie", &self.cookie)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap()
    }

    pub fn claim(&mut self) {
        let code = self.codes.lock().unwrap().last().unwrap().clone();
        let password = password();
        self.post(
            "/setup",
            &[
                ("code", &code),
                ("password", &password),
                ("repeat", &password),
            ],
        );
    }

    pub fn pairing_code(&mut self) -> String {
        let page = self.post("/settings/pcs", &[]);
        let from = page.find("<code class=\"code\">").expect("a code") + 19;
        page[from..].split('<').next().unwrap().to_owned()
    }

    pub fn store(&self) -> Store {
        Store::open(&self.folder.path().join(DATABASE)).unwrap()
    }
}

pub struct Pc {
    pub folder: tempfile::TempDir,
    pub tokens: Memory,
    pub client: Client,
}

impl Pc {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let tokens = Memory::default();
        let client = Client::open(folder.path(), Box::new(tokens.clone())).unwrap();
        Self {
            folder,
            tokens,
            client,
        }
    }

    pub fn connected(server: &mut Server, name: &str) -> Self {
        let pc = Self::new();
        let code = server.pairing_code();
        pc.client.connect(&server.url(), &code, name).unwrap();
        pc
    }

    /// The database as the app's window sees it.
    pub fn store(&self) -> Store {
        Store::open(&self.folder.path().join(DATABASE)).unwrap()
    }

    pub fn sync(&self) {
        self.client.sync();
        assert_eq!(self.client.status().problem, None);
    }
}
