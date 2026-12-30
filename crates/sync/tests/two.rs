//! Two copies of the app and a server, talking over HTTP on this computer.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use jiff::civil::{Date, date};
use todo_hub_core::Repeat;
use todo_hub_server::{App, Config, DATABASE, Link};
use todo_hub_store::{Store, TaskData};
use todo_hub_sync::{Client, TokenStore};

const TODAY: Date = date(2027, 1, 5);

/// Keeps a token in memory, where the app encrypts it into a file.
#[derive(Default, Clone)]
struct Memory(Arc<Mutex<Option<String>>>);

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

struct Server {
    folder: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    address: SocketAddr,
    running: Option<tokio::task::JoinHandle<()>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    codes: Arc<Mutex<Vec<String>>>,
    cookie: String,
}

/// Invented for each run.
fn password() -> String {
    format!("invented {}", std::process::id()).repeat(2)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into()
}

impl Server {
    fn new() -> Self {
        let mut server = Self {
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
    fn start(&mut self) {
        let config = Config {
            data_dir: PathBuf::from(self.folder.path()),
            auth_username: "sample".into(),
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

    fn stop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.runtime.block_on(self.running.take().unwrap());
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> String {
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

    fn claim(&mut self) {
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

    fn pairing_code(&mut self) -> String {
        let page = self.post("/settings/pcs", &[]);
        let from = page.find("<code class=\"code\">").expect("a code") + 19;
        page[from..].split('<').next().unwrap().to_owned()
    }

    fn store(&self) -> Store {
        Store::open(&self.folder.path().join(DATABASE)).unwrap()
    }
}

struct Pc {
    folder: tempfile::TempDir,
    tokens: Memory,
    client: Client,
}

impl Pc {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let tokens = Memory::default();
        let client = Client::open(folder.path(), Box::new(tokens.clone())).unwrap();
        Self {
            folder,
            tokens,
            client,
        }
    }

    fn connected(server: &mut Server, name: &str) -> Self {
        let pc = Self::new();
        let code = server.pairing_code();
        pc.client.connect(&server.url(), &code, name).unwrap();
        pc
    }

    /// The database as the app's window sees it.
    fn store(&self) -> Store {
        Store::open(&self.folder.path().join(DATABASE)).unwrap()
    }

    fn sync(&self) {
        self.client.sync();
        assert_eq!(self.client.status().problem, None);
    }
}

fn titled(title: &str) -> TaskData {
    TaskData {
        title: title.to_owned(),
        ..TaskData::default()
    }
}

fn edit(store: &Store, id: &str, change: impl FnOnce(&mut TaskData)) {
    let mut data = store.task(id).unwrap().unwrap().data;
    change(&mut data);
    store.update_task(id, &data).unwrap();
}

fn later() {
    sleep(Duration::from_millis(3));
}

#[test]
fn two_pcs_change_things_offline_and_then_agree() {
    let mut server = Server::new();
    // Each PC has to-dos before it is ever connected.
    let a = Pc::new();
    let shared = a.store().add_task(&titled("Start")).unwrap();
    let water = a
        .store()
        .add_task(&TaskData {
            due_date: Some(TODAY),
            repeat: Repeat::parse("every day"),
            ..titled("Water")
        })
        .unwrap();
    let old = a.store().add_task(&titled("Old")).unwrap();
    let code = server.pairing_code();
    a.client.connect(&server.url(), &code, "Desk").unwrap();
    let b = Pc::connected(&mut server, "Laptop");
    a.sync();
    b.sync();
    assert_eq!(b.store().open_tasks().unwrap().len(), 3);

    server.stop();
    a.client.sync();
    assert_eq!(
        a.client.status().problem.as_deref(),
        Some("Server not reachable")
    );
    edit(&a.store(), &shared, |data| data.title = "From A".into());
    a.store().set_done(&water, true, TODAY).unwrap();
    a.store().delete_task(&old).unwrap();
    later();
    edit(&b.store(), &shared, |data| {
        data.title = "From B".into();
        data.notes = "B notes".into();
    });
    b.store().set_done(&water, true, TODAY).unwrap();
    edit(&b.store(), &old, |data| data.title = "Still editing".into());

    server.start();
    a.sync();
    b.sync();
    a.sync();
    let here = a.store().open_tasks().unwrap();
    assert_eq!(here, b.store().open_tasks().unwrap());
    assert_eq!(here, server.store().open_tasks().unwrap());
    let data = a.store().task(&shared).unwrap().unwrap().data;
    assert_eq!(
        (data.title.as_str(), data.notes.as_str()),
        ("From B", "B notes")
    );
    assert!(a.store().history(&shared, "title").unwrap().len() == 3);
    assert_eq!(here.len(), 2, "one next task, and no deleted one");
    assert_eq!(server.store().done_tasks(10).unwrap().len(), 1);
}

#[test]
fn a_removed_pc_is_told_so_and_can_be_connected_again() {
    let mut server = Server::new();
    let pc = Pc::connected(&mut server, "Desk");
    pc.sync();
    assert_eq!(pc.client.status().server.as_deref(), Some(&*server.url()));
    assert!(pc.client.status().last_sync.is_some());
    let id = server.store().devices().unwrap()[0].id.clone();
    server.post(&format!("/settings/pcs/{id}/remove"), &[]);
    pc.client.sync();
    assert!(
        pc.client
            .status()
            .problem
            .unwrap()
            .contains("no longer accepts")
    );
    pc.client.disconnect().unwrap();
    assert!(pc.client.status().server.is_none());
    assert!(pc.tokens.load().unwrap().is_none());
    pc.store().add_task(&titled("Meanwhile")).unwrap();
    let code = server.pairing_code();
    pc.client.connect(&server.url(), &code, "Desk").unwrap();
    pc.sync();
    assert_eq!(server.store().open_tasks().unwrap().len(), 1);
}

#[test]
fn the_connection_is_kept_and_the_app_syncs_by_itself() {
    let mut server = Server::new();
    let pc = Pc::connected(&mut server, "Desk");
    let Pc {
        folder,
        tokens,
        client,
    } = pc;
    drop(client);
    let client = Arc::new(Client::open(folder.path(), Box::new(tokens)).unwrap());
    assert!(client.status().server.is_some());
    let running = client.clone().run();
    Store::open(&folder.path().join(DATABASE))
        .unwrap()
        .add_task(&titled("By itself"))
        .unwrap();
    server.store().add_task(&titled("From the server")).unwrap();
    let pc = Store::open(&folder.path().join(DATABASE)).unwrap();
    // The spec says within ten seconds.
    for _ in 0..100 {
        if server.store().open_tasks().unwrap().len() == 2 && pc.open_tasks().unwrap().len() == 2 {
            break;
        }
        sleep(Duration::from_millis(100));
    }
    assert_eq!(server.store().open_tasks().unwrap().len(), 2);
    assert_eq!(pc.open_tasks().unwrap().len(), 2);
    running.stop();
}

#[test]
fn a_wrong_code_and_an_unsafe_address_are_refused_in_words() {
    let mut server = Server::new();
    let pc = Pc::new();
    server.pairing_code();
    let problem = pc
        .client
        .connect(&server.url(), "0000-0000-0000-0000", "Desk")
        .unwrap_err();
    assert!(problem.contains("code"), "{problem}");
    for address in [
        "http://todo.example.org",
        "http://203.0.113.5:20190",
        "http://3405803781",
        "http://0xCB007105",
        "http://user@127.0.0.1",
        "ftp://box.local",
        "box.local",
        "http://box.local/path",
    ] {
        let problem = pc.client.connect(address, "x", "Desk").unwrap_err();
        assert!(!problem.contains("not reachable"), "{address}: {problem}");
    }
    assert!(pc.client.status().server.is_none());
}
