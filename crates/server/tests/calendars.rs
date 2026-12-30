//! Accounts, the calendar screens and what a PC gets, against a fake server with invented data.

mod common;

use std::sync::{Arc, LazyLock, Mutex};

use axum::http::{Request, StatusCode, header};
use common::{PASSWORD, Site, Visitor};
use todo_hub_calendars::Rules;
use todo_hub_calendars::fake::{Fake, Mode, password};

const FIRST: &str = "someone@example.com";
const SECOND: &str = "other@example.com";
static SECRET: LazyLock<String> = LazyLock::new(password);
static OTHER: LazyLock<String> = LazyLock::new(password);

/// An all-day event on a date near today, so that it shows on Today and Upcoming.
fn event(uid: &str, title: &str, days: i64, extra: &str) -> String {
    let today = jiff::Zoned::now().date();
    let day = today.checked_add(jiff::Span::new().days(days)).unwrap();
    format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{title}\r\nDTSTART;VALUE=DATE:{}\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n",
        day.strftime("%Y%m%d")
    )
}

fn fake() -> Fake {
    let fake = Fake::start();
    fake.account(FIRST, &SECRET);
    fake.account(SECOND, &OTHER);
    fake.calendar(FIRST, "home", "Home things");
    fake.calendar(SECOND, "club", "Club nights");
    fake.put(
        FIRST,
        "home",
        "a.ics",
        &event(
            "a",
            "Dentist &lt;b&gt;",
            0,
            "LOCATION:Main street\r\nURL:https://example.org/d\r\n",
        ),
    );
    fake.put(
        SECOND,
        "club",
        "b.ics",
        &event("b", "Rehearsal", 1, "URL:javascript:alert(1)\r\n"),
    );
    fake
}

fn site(fake: &Fake) -> Site {
    Site::with_calendars(Rules::test(&fake.url()), None)
}

async fn add(visitor: &mut Visitor<'_>, address: &str, password: &str) -> common::Answer {
    visitor
        .post("/accounts", &[("address", address), ("password", password)])
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_show_on_every_screen_and_are_removed_again() {
    let fake = fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    let empty = visitor.get("/accounts").await.body;
    assert!(empty.contains("app-specific password"), "{empty}");

    // Spaces that come along from copying are dropped.
    let answer = add(&mut visitor, FIRST, &format!(" {} ", *SECRET)).await;
    assert_eq!(answer.location(), "/accounts", "{}", answer.body);
    let answer = add(&mut visitor, SECOND, &OTHER).await;
    assert_eq!(answer.location(), "/accounts", "{}", answer.body);

    let accounts = visitor.get("/accounts").await.body;
    for words in [FIRST, SECOND, "Home things", "Club nights", "Fetched"] {
        assert!(accounts.contains(words), "{words}");
    }
    assert!(!accounts.contains(SECRET.as_str()));

    let today = visitor.get("/").await.body;
    assert!(today.contains("Dentist"), "{today}");
    // Text from a calendar is shown, never run.
    assert!(today.contains("&amp;lt;b&amp;gt;") && !today.contains("Dentist <b>"));
    assert!(today.contains("href=\"https://example.org/d\""));
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("Rehearsal") && !upcoming.contains("javascript:"));

    let day = jiff::Zoned::now().date();
    for view in ["month", "week", "agenda"] {
        let page = visitor
            .get(&format!("/calendar?view={view}&date={day}"))
            .await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(page.body.contains("Dentist"), "{view}");
        assert!(page.body.to_lowercase().contains("today"), "{view}");
    }
    // Far away, and addresses that make no sense.
    for path in [
        "/calendar?view=week&date=2090-01-01",
        "/calendar?view=nonsense&date=nonsense",
        "/calendar?date=9999-12-31",
        "/calendar?view=week&date=-009999-01-01",
    ] {
        assert_eq!(visitor.get(path).await.status, StatusCode::OK, "{path}");
    }

    // The password is sealed in the database, and nowhere in it as it is.
    let database = std::fs::read(site.folder.path().join("todo-hub.db")).unwrap();
    let wal = std::fs::read(site.folder.path().join("todo-hub.db-wal")).unwrap_or_default();
    for bytes in [database, wal] {
        assert!(!bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
    }

    // Changed and deleted at Apple: follows on request.
    fake.put(FIRST, "home", "a.ics", &event("a", "Dentist later", 0, ""));
    fake.remove(SECOND, "club", "b.ics");
    let answer = visitor.post("/calendars/refresh", &[("back", "/")]).await;
    assert_eq!(answer.location(), "/");
    let today = visitor.get("/").await.body;
    assert!(today.contains("Dentist later"));
    assert!(!visitor.get("/upcoming").await.body.contains("Rehearsal"));

    // Hidden calendars show nowhere.
    let store = site.store().calendars().unwrap();
    let home = store.iter().find(|c| c.name == "Home things").unwrap();
    visitor
        .post(&format!("/calendars/{}", home.id), &[("color", "5")])
        .await;
    assert!(!visitor.get("/").await.body.contains("Dentist"));
    visitor
        .post(
            &format!("/calendars/{}", home.id),
            &[("shown", "1"), ("color", "5")],
        )
        .await;
    assert!(visitor.get("/").await.body.contains("cal-5"));

    let ids = site.store().calendar_accounts().unwrap();
    for account in ids {
        visitor
            .post(&format!("/accounts/{}/remove", account.id), &[])
            .await;
    }
    let today = visitor.get("/").await.body;
    assert!(!today.contains("Dentist") && !visitor.get("/accounts").await.body.contains(FIRST));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_password_and_a_dead_server_add_nothing_and_say_why() {
    let fake = fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    let wrong = password();
    let answer = add(&mut visitor, FIRST, &wrong).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(answer.body.contains("Apple refused the password"));
    assert!(!answer.body.contains(&wrong));
    fake.mode(Mode::Garbage);
    let answer = add(&mut visitor, FIRST, &SECRET).await;
    assert!(answer.body.contains("could not be read"), "{}", answer.body);
    for bad in [
        ("no-at-sign", SECRET.as_str()),
        ("a:b@example.com", SECRET.as_str()),
        (FIRST, &SECRET[..0]),
    ] {
        let answer = add(&mut visitor, bad.0, bad.1).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert!(site.store().calendar_accounts().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn later_failures_keep_the_appointments_and_a_refused_password_stops_the_tries() {
    let fake = fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, FIRST, &SECRET).await;
    fake.mode(Mode::Broken);
    visitor.post("/calendars/refresh", &[]).await;
    assert!(visitor.get("/").await.body.contains("Dentist"));
    assert!(visitor.get("/accounts").await.body.contains("error 500"));

    fake.mode(Mode::Normal);
    let renewed = password();
    fake.account(FIRST, &renewed);
    visitor.post("/calendars/refresh", &[]).await;
    let accounts = visitor.get("/accounts").await.body;
    assert!(accounts.contains("Apple refused the password"));
    assert!(visitor.get("/").await.body.contains("Dentist"));
    fake.clear_log();
    visitor.post("/calendars/refresh", &[]).await;
    assert!(fake.log().is_empty(), "tried again with a refused password");

    add(&mut visitor, FIRST, &renewed).await;
    let accounts = visitor.get("/accounts").await.body;
    assert!(!accounts.contains("Apple refused"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_pc_gets_the_snapshot_with_its_token_only() {
    let fake = fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, FIRST, &SECRET).await;

    let mut stranger = site.visitor();
    assert_eq!(
        stranger.get("/api/calendars").await.status,
        StatusCode::UNAUTHORIZED
    );
    // The signed-in cookie does not open it either.
    assert_eq!(
        visitor.get("/api/calendars").await.status,
        StatusCode::UNAUTHORIZED
    );
    let token = site.device_token().await;
    let answer = stranger
        .send(
            Request::get("/api/calendars").header(header::AUTHORIZATION, format!("Bearer {token}")),
            String::new(),
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    assert!(answer.body.contains(FIRST) && answer.body.contains("Dentist"));
    for (what, secret) in [SECRET.as_str(), "sealed", PASSWORD].iter().enumerate() {
        assert!(
            !answer.body.contains(secret),
            "secret {what} is in the answer"
        );
    }
}

/// Nothing of the password reaches the log.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_never_has_the_password() {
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
    // For every thread, also the one that asks the calendar server, and for the `log` crate
    // the HTTP client writes to.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only logger of this test run");
    let fake = fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, FIRST, &SECRET).await;
    fake.account(FIRST, &password());
    visitor.post("/calendars/refresh", &[]).await;
    let log = String::from_utf8_lossy(&kept.0.lock().unwrap()).into_owned();
    assert!(log.contains("not fetched"), "nothing was logged");
    // Nor as the request header carries it.
    let header = data_encoding::BASE64.encode(format!("{FIRST}:{}", *SECRET).as_bytes());
    assert!(!log.contains(SECRET.as_str()) && !log.contains(&header));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_fetch_that_breaks_off_keeps_what_it_read_and_goes_on() {
    let fake = fake();
    for number in 0..60 {
        let name = format!("n{number:02}.ics");
        fake.put(FIRST, "home", &name, &event(&name, "Many", 0, ""));
    }
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    // 61 events are two reads; the second one fails.
    fake.mode(Mode::BrokenAfter(1));
    let answer = add(&mut visitor, FIRST, &SECRET).await;
    assert_eq!(answer.location(), "/accounts", "{}", answer.body);
    assert_eq!(site.store().calendar_records().unwrap().len(), 50);
    let accounts = visitor.get("/accounts").await.body;
    assert!(accounts.contains("error 500"), "the page does not say why");
    assert!(!accounts.contains("not reachable"));

    fake.mode(Mode::Normal);
    fake.clear_log();
    visitor.post("/calendars/refresh", &[]).await;
    assert_eq!(site.store().calendar_records().unwrap().len(), 61);
    assert!(!visitor.get("/accounts").await.body.contains("error 500"));
}
