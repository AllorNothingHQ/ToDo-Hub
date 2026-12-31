//! Google accounts in the Windows app and on a server, against fake servers with invented data.

mod common;

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::{Site, Visitor};
use serde_json::json;
use todo_hub_calendars::Rules;
use todo_hub_calendars::fake::{Fake as Apple, password};
use todo_hub_calendars::google::Endpoints;
use todo_hub_calendars::google_fake::{Consent, Fake, Mode};
use todo_hub_server::{Desktop, Link, LinkStatus};

const FIRST: &str = "first@example.com";
const SECOND: &str = "second@example.com";
const KEY: &str = "window key of this run";
const HERE: &str = "127.0.0.1:50000";
const CODE: &str = "AB12-CD34-EF56";

#[derive(Default)]
struct FakeLink {
    server: Option<String>,
    sent: Mutex<Vec<String>>,
}

impl Link for FakeLink {
    fn status(&self) -> LinkStatus {
        LinkStatus {
            server: self.server.clone(),
            ..LinkStatus::default()
        }
    }

    fn connect(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn disconnect(&self) -> Result<(), String> {
        Ok(())
    }

    fn send_google(&self, secret: &[u8]) -> Result<String, String> {
        self.sent
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(secret).into_owned());
        Ok(CODE.to_owned())
    }
}

struct NoNotes;

impl todo_hub_server::Notes for NoNotes {
    fn status(&self) -> todo_hub_server::NotesStatus {
        Default::default()
    }

    fn choose_folder(&self) -> Result<(), String> {
        Ok(())
    }

    fn save(&self, _: &str, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The app, with the addresses it wanted to open in the browser.
struct Pc {
    site: Site,
    opened: Arc<Mutex<Vec<String>>>,
    link: Arc<FakeLink>,
}

impl Pc {
    fn new(google: &Fake, apple: &Apple, server: Option<&str>) -> Self {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = opened.clone();
        let link = Arc::new(FakeLink {
            server: server.map(str::to_owned),
            ..FakeLink::default()
        });
        let desktop = Desktop {
            key: KEY.to_owned(),
            link: link.clone(),
            notes: Arc::new(NoNotes),
            shell: Arc::new(common::FakeShell::default()),
            browser: Box::new(move |url| seen.lock().unwrap().push(url.to_owned())),
        };
        let site = Site::with(
            Rules::test(&apple.url()),
            Endpoints::test(&google.url()),
            Some(desktop),
        );
        Self { site, opened, link }
    }

    /// The app's window, after the first login.
    async fn window(&self) -> Visitor<'_> {
        let mut visitor = self.site.visitor();
        visitor.peer = HERE;
        visitor.cookie = format!("todohub_window={KEY}");
        let code = self.site.code();
        let words = common::PASSWORD;
        visitor
            .post(
                "/setup",
                &[("code", &code), ("password", words), ("repeat", words)],
            )
            .await;
        visitor.cookie = format!("todohub_window={KEY}");
        visitor
    }

    fn last_opened(&self) -> String {
        self.opened.lock().unwrap().last().cloned().unwrap()
    }
}

/// Asks a server for a page, as a browser does; returns its `Location` and the whole answer.
fn browse(url: &str) -> (String, String) {
    let rest = url.strip_prefix("http://").expect("a plain address");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut stream = TcpStream::connect(host).expect("something listens");
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    let location = answer
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .unwrap_or_default()
        .to_owned();
    (location, answer)
}

/// What the person does in the browser: the Google page, then back to this computer.
fn in_the_browser(url: &str) -> String {
    let (back, _) = browse(url);
    browse(&back).1
}

fn event(id: &str, title: &str) -> serde_json::Value {
    let day = jiff::Zoned::now().date();
    let after = day.tomorrow().unwrap();
    json!({"id": id, "summary": title,
           "start": {"date": day.to_string()}, "end": {"date": after.to_string()}})
}

fn google() -> Fake {
    let fake = Fake::start();
    for (address, title) in [(FIRST, "Dentist at first"), (SECOND, "Choir at second")] {
        fake.account(address);
        fake.put(address, address, event("e", title));
    }
    fake
}

/// Signs `address` in, typing the client once.
async fn sign_in(pc: &Pc, window: &mut Visitor<'_>, fake: &Fake, address: &str) -> String {
    let (id, secret) = fake.client();
    fake.signs_in_as(address);
    let answer = window
        .post(
            "/accounts/google",
            &[("client_id", &id), ("client_secret", &secret)],
        )
        .await;
    assert_eq!(answer.location(), "/accounts", "{}", answer.body);
    let url = pc.last_opened();
    tokio::task::spawn_blocking(move || in_the_browser(&url))
        .await
        .unwrap()
}

/// Waits until the background fetch has brought `words` to Today.
async fn shows(window: &mut Visitor<'_>, words: &str) -> bool {
    for _ in 0..100 {
        if window.get("/").await.body.contains(words) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

fn files_hold(site: &Site, words: &str) -> bool {
    std::fs::read_dir(site.folder.path()).unwrap().any(|entry| {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap_or_default();
        bytes.windows(words.len()).any(|w| w == words.as_bytes())
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn two_google_and_two_apple_accounts_show_together() {
    let fake = google();
    let apple = Apple::start();
    let secrets: Vec<String> = [password(), password()].into();
    let apple_accounts = ["one@example.com", "two@example.com"];
    for (address, secret) in apple_accounts.iter().zip(&secrets) {
        apple.account(address, secret);
        apple.calendar(address, "c", "Apple things");
    }
    let pc = Pc::new(&fake, &apple, None);
    let mut window = pc.window().await;
    let empty = window.get("/accounts").await.body;
    for words in [
        "Add Google account",
        "Desktop app",
        "In production",
        "not verified",
    ] {
        assert!(empty.contains(words), "{words}");
    }
    for (address, secret) in apple_accounts.iter().zip(&secrets) {
        window
            .post("/accounts", &[("address", address), ("password", secret)])
            .await;
    }
    for address in [FIRST, SECOND] {
        let page = sign_in(&pc, &mut window, &fake, address).await;
        assert!(page.contains("Signed in"), "{page}");
    }
    assert!(shows(&mut window, "Dentist at first").await);
    assert!(shows(&mut window, "Choir at second").await);
    let accounts = pc.site.store().calendar_accounts().unwrap();
    assert_eq!(accounts.len(), 4);
    assert_eq!(accounts.iter().filter(|a| a.source == "google").count(), 2);

    // The same account again is the same account. The saved client needs no new secret.
    let (id, secret) = fake.client();
    fake.signs_in_as(FIRST);
    window
        .post(
            "/accounts/google",
            &[("client_id", &id), ("client_secret", "")],
        )
        .await;
    let url = pc.last_opened();
    tokio::task::spawn_blocking(move || in_the_browser(&url))
        .await
        .unwrap();
    assert_eq!(pc.site.store().calendar_accounts().unwrap().len(), 4);

    // Nothing secret is on a page or lies open in the data folder.
    let page = window.get("/accounts").await.body;
    for hidden in fake.issued().iter().chain([&secret]) {
        assert!(!page.contains(hidden.as_str()));
        assert!(!files_hold(&pc.site, hidden), "lies in the data folder");
    }
    assert!(page.contains("myaccount.google.com/permissions"));

    // Removing takes the appointments with it and tells Google nothing.
    fake.clear_log();
    for account in accounts.iter().filter(|a| a.source == "google") {
        window
            .post(&format!("/accounts/{}/remove", account.id), &[])
            .await;
    }
    let today = window.get("/").await.body;
    assert!(!today.contains("Dentist at first") && !today.contains("Choir at second"));
    assert!(fake.log().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_and_wrong_entries_add_nothing_and_say_why() {
    let fake = google();
    let pc = Pc::new(&fake, &Apple::start(), None);
    let mut window = pc.window().await;
    let answer = window
        .post(
            "/accounts/google",
            &[("client_id", ""), ("client_secret", "")],
        )
        .await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    for (consent, words) in [
        (Consent::No, "cancelled at Google"),
        (Consent::OnlyOnePermission, "both permissions"),
    ] {
        fake.consent(consent);
        sign_in(&pc, &mut window, &fake, FIRST).await;
        let page = window.get("/accounts").await.body;
        assert!(page.contains(words), "{words}: {page}");
    }
    fake.consent(Consent::Yes);
    // A client ID and secret Google does not know.
    let wrong = password();
    window
        .post(
            "/accounts/google",
            &[("client_id", &wrong), ("client_secret", &wrong)],
        )
        .await;
    let url = pc.last_opened();
    assert!(url.contains("client_id="));
    // Cancel: nothing listens any more.
    window.post("/accounts/google/cancel", &[]).await;
    let page = window.get("/accounts").await.body;
    assert!(page.contains("Add Google account"));
    assert!(pc.site.store().calendar_accounts().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_access_and_too_many_requests_stop_the_tries() {
    let fake = google();
    let pc = Pc::new(&fake, &Apple::start(), None);
    let mut window = pc.window().await;
    sign_in(&pc, &mut window, &fake, FIRST).await;
    assert!(shows(&mut window, "Dentist at first").await);

    for mode in [Mode::Broken, Mode::Garbage] {
        fake.mode(mode);
        window.post("/calendars/refresh", &[]).await;
        assert!(window.get("/").await.body.contains("Dentist at first"));
        assert!(
            window
                .get("/accounts")
                .await
                .body
                .contains("tries again later")
        );
    }

    fake.mode(Mode::Busy);
    window.post("/calendars/refresh", &[]).await;
    assert!(
        window
            .get("/accounts")
            .await
            .body
            .contains("asking to wait")
    );
    fake.clear_log();
    window.post("/calendars/refresh", &[]).await;
    assert!(fake.log().is_empty(), "asked again while told to wait");

    // Signing in again is allowed at once, and clears the wait.
    fake.mode(Mode::Normal);
    sign_in(&pc, &mut window, &fake, FIRST).await;
    assert!(
        !window
            .get("/accounts")
            .await
            .body
            .contains("asking to wait")
    );

    fake.revoke(FIRST);
    window.post("/calendars/refresh", &[]).await;
    let page = window.get("/accounts").await.body;
    assert!(page.contains("Sign in again"), "{page}");
    assert!(window.get("/").await.body.contains("Dentist at first"));
    fake.clear_log();
    window.post("/calendars/refresh", &[]).await;
    assert!(fake.log().is_empty(), "tried again without access");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_that_began_before_a_new_sign_in_does_not_undo_it() {
    let fake = google();
    let pc = Pc::new(&fake, &Apple::start(), None);
    let mut window = pc.window().await;
    sign_in(&pc, &mut window, &fake, FIRST).await;
    assert!(shows(&mut window, "Dentist at first").await);

    // A fetch hangs at Google while the access is taken back and given anew.
    fake.slow_once(Duration::from_secs(3));
    let mut other = pc.site.visitor();
    other.peer = window.peer;
    other.cookie.clone_from(&window.cookie);
    let old = async {
        other.get("/accounts").await;
        other.post("/calendars/refresh", &[]).await;
    };
    let new = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        fake.revoke(FIRST);
        sign_in(&pc, &mut window, &fake, FIRST).await;
    };
    tokio::join!(old, new);
    tokio::time::sleep(Duration::from_secs(4)).await;
    let page = window.get("/accounts").await.body;
    assert!(!page.contains("Sign in again"), "{page}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_app_sends_the_access_to_its_server_and_keeps_none() {
    let fake = google();
    let pc = Pc::new(&fake, &Apple::start(), Some("http://box.local:20190"));
    let mut window = pc.window().await;
    let page = window.get("/accounts").await.body;
    assert!(page.contains("goes to your server"), "{page}");
    sign_in(&pc, &mut window, &fake, FIRST).await;
    let page = window.get("/accounts").await.body;
    assert!(page.contains(CODE) && page.contains(FIRST), "{page}");
    let sent = pc.link.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("refresh_token") && sent[0].contains(FIRST));
    assert!(pc.site.store().calendar_accounts().unwrap().is_empty());
    for hidden in fake.issued() {
        assert!(!files_hold(&pc.site, &hidden));
    }
    window.post("/accounts/google/cancel", &[]).await;
    assert!(!window.get("/accounts").await.body.contains(CODE));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_says_that_google_needs_the_windows_app() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let page = owner.get("/accounts").await.body;
    assert!(page.contains("need the ToDo-Hub Windows app"), "{page}");
    assert!(!page.contains("client_id"));
    let answer = owner
        .post(
            "/accounts/google",
            &[("client_id", "a"), ("client_secret", "b")],
        )
        .await;
    assert!(answer.status.is_client_error(), "{}", answer.status);
}

/// Nothing secret of a sign-in or a fetch reaches the log.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_never_has_a_secret() {
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let kept = Kept::default();
    let writer = kept.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only logger of this test run");
    let fake = google();
    let pc = Pc::new(&fake, &Apple::start(), None);
    let mut window = pc.window().await;
    sign_in(&pc, &mut window, &fake, FIRST).await;
    assert!(shows(&mut window, "Dentist at first").await);
    let mut hidden = fake.issued();
    hidden.push(fake.client().1);
    hidden.extend(
        fake.log()
            .iter()
            .filter_map(|r| r.fields.get("code").cloned()),
    );
    fake.revoke(FIRST);
    window.post("/calendars/refresh", &[]).await;
    let log = String::from_utf8_lossy(&kept.0.lock().unwrap()).into_owned();
    assert!(log.contains("not fetched"), "nothing was logged");
    assert!(hidden.len() >= 4);
    for secret in hidden {
        assert!(!log.contains(&secret), "a secret is in the log");
    }
}
