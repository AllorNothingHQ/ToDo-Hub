//! Connecting a PC, the sync route, and the app's own window.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{Request, StatusCode, header};
use common::{Answer, Site, Visitor};
use todo_hub_server::{Desktop, Link, LinkStatus};

async fn api(visitor: &mut Visitor<'_>, path: &str, token: Option<&str>, body: &str) -> Answer {
    let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    visitor.send(request, body.to_owned()).await
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text.find(start).expect(start) + start.len();
    text[from..].split(end).next().unwrap()
}

/// Asks for a pairing code under Settings.
async fn code_from(visitor: &mut Visitor<'_>) -> String {
    let page = visitor.post("/settings/pcs", &[]).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    between(&page.body, "<code class=\"code\">", "</code>").to_owned()
}

fn pair_body(code: &str) -> String {
    format!(r#"{{"code":"{code}","name":"Desk PC"}}"#)
}

const EMPTY_SYNC: &str = r#"{"protocol":1,"device":"pc","cursor":0,"mark":null,"changes":[]}"#;

#[tokio::test]
async fn a_code_connects_one_pc_once_and_its_token_opens_only_sync() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let code = code_from(&mut owner).await;

    let mut pc = site.visitor();
    let answer = api(&mut pc, "/api/pair", None, &pair_body(&code)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let token = between(&answer.body, "\"token\":\"", "\"").to_owned();
    assert!(token.starts_with("th_") && token.len() > 40);
    let again = api(&mut pc, "/api/pair", None, &pair_body(&code)).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);

    let synced = api(&mut pc, "/api/sync", Some(&token), EMPTY_SYNC).await;
    assert_eq!(synced.status, StatusCode::OK, "{}", synced.body);
    assert!(synced.body.contains("\"changes\":[]"));
    for wrong in [None, Some("th_guess")] {
        let answer = api(&mut pc, "/api/sync", wrong, EMPTY_SYNC).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    }
    // The browser's cookie does not open sync, and the token opens no page.
    let cookie_only = api(&mut owner, "/api/sync", None, EMPTY_SYNC).await;
    assert_eq!(cookie_only.status, StatusCode::UNAUTHORIZED);
    let page = pc
        .send(
            Request::get("/").header(header::AUTHORIZATION, format!("Bearer {token}")),
            String::new(),
        )
        .await;
    assert_eq!(page.location(), "/login");

    let settings = owner.get("/settings").await.body;
    assert!(settings.contains("Desk PC"));
    assert!(!settings.contains(&token) && !settings.contains(&code));
    let id = between(&settings, "action=\"/settings/pcs/", "/remove\"").to_owned();
    owner.post(&format!("/settings/pcs/{id}/remove"), &[]).await;
    let removed = api(&mut pc, "/api/sync", Some(&token), EMPTY_SYNC).await;
    assert_eq!(removed.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn guessing_the_code_is_limited() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let code = code_from(&mut owner).await;
    let mut guesser = site.visitor();
    for _ in 0..10 {
        let answer = api(
            &mut guesser,
            "/api/pair",
            None,
            &pair_body("0000-0000-0000-0000"),
        )
        .await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    }
    let answer = api(&mut guesser, "/api/pair", None, &pair_body(&code)).await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn nothing_syncs_before_the_first_login() {
    let site = Site::new();
    let mut pc = site.visitor();
    let pair = api(
        &mut pc,
        "/api/pair",
        None,
        &pair_body("0000-0000-0000-0000"),
    )
    .await;
    assert_eq!(pair.status, StatusCode::FORBIDDEN);
    let sync = api(&mut pc, "/api/sync", Some("th_guess"), EMPTY_SYNC).await;
    assert_eq!(sync.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_bad_record_gets_a_plain_refusal() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let code = code_from(&mut owner).await;
    let mut pc = site.visitor();
    let answer = api(&mut pc, "/api/pair", None, &pair_body(&code)).await;
    let token = between(&answer.body, "\"token\":\"", "\"").to_owned();
    let bad = EMPTY_SYNC.replace(
        "[]",
        r#"[{"entity":"tasks","id":"a","field":"title","value":"x","at":-1,"device":"pc"}]"#,
    );
    let answer = api(&mut pc, "/api/sync", Some(&token), &bad).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
}

/// Saving a page that was open while something else changed the to-do.
#[tokio::test]
async fn saving_an_edit_page_keeps_what_changed_meanwhile() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    visitor
        .post("/tasks", &[("text", "sweep today"), ("back", "/")])
        .await;
    let today = visitor.get("/").await.body;
    let id = between(&today, "href=\"/tasks/", "?").to_owned();
    let page = visitor.get(&format!("/tasks/{id}")).await.body;
    let was = between(&page, "name=\"was\" value=\"", "\"")
        .replace("&quot;", "\"")
        .replace("&amp;", "&");
    let date = between(&page, "name=\"date\" value=\"", "\"").to_owned();
    let form = |title: &'static str, notes: &'static str, was: &str| {
        vec![
            ("title", title.to_owned()),
            ("notes", notes.to_owned()),
            ("list", String::new()),
            ("tags", String::new()),
            ("priority", "0".to_owned()),
            ("date", date.clone()),
            ("time", String::new()),
            ("every", "1".to_owned()),
            ("unit", String::new()),
            ("was", was.to_owned()),
        ]
    };
    let send = |fields: Vec<(&'static str, String)>| fields;
    // Someone else renames it while the page is open.
    let renamed = send(form("sweep the yard", "", &was));
    let borrowed: Vec<(&str, &str)> = renamed.iter().map(|(n, v)| (*n, v.as_str())).collect();
    visitor.post(&format!("/tasks/{id}"), &borrowed).await;
    // The old page only adds notes.
    let notes = send(form("sweep", "with the broom", &was));
    let borrowed: Vec<(&str, &str)> = notes.iter().map(|(n, v)| (*n, v.as_str())).collect();
    visitor.post(&format!("/tasks/{id}"), &borrowed).await;

    let after = visitor.get("/").await.body;
    assert!(after.contains("sweep the yard") && after.contains("with the broom"));
    let history = visitor.get(&format!("/tasks/{id}")).await.body;
    assert!(history.contains("Earlier values"));
}

#[tokio::test]
async fn the_version_moves_only_for_changes_from_elsewhere() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let before = owner.get("/version").await.body;
    owner.post("/tasks", &[("text", "own")]).await;
    assert_eq!(owner.get("/version").await.body, before);

    let code = code_from(&mut owner).await;
    let mut pc = site.visitor();
    let answer = api(&mut pc, "/api/pair", None, &pair_body(&code)).await;
    let token = between(&answer.body, "\"token\":\"", "\"").to_owned();
    let change = EMPTY_SYNC.replace(
        "[]",
        r#"[{"entity":"tasks","id":"a","field":"title","value":"from the pc","at":5,"device":"pc"}]"#,
    );
    api(&mut pc, "/api/sync", Some(&token), &change).await;
    assert_ne!(owner.get("/version").await.body, before);
}

#[derive(Default)]
struct FakeLink(Mutex<LinkStatus>);

impl Link for FakeLink {
    fn status(&self) -> LinkStatus {
        self.0.lock().unwrap().clone()
    }

    fn connect(&self, address: &str, code: &str, _name: &str) -> Result<(), String> {
        if code != "good" {
            return Err("That code is not right.".into());
        }
        self.0.lock().unwrap().server = Some(address.to_owned());
        Ok(())
    }

    fn disconnect(&self) -> Result<(), String> {
        *self.0.lock().unwrap() = LinkStatus::default();
        Ok(())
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

const KEY: &str = "window key of this run";
const HERE: &str = "127.0.0.1:50000";

fn window(site: &Site) -> Visitor<'_> {
    let mut visitor = site.visitor();
    visitor.peer = HERE;
    visitor.cookie = format!("todohub_window={KEY}");
    visitor
}

fn app_site() -> Site {
    Site::open(Some(Desktop {
        browser: Box::new(|_| {}),
        notes: Arc::new(NoNotes),
        shell: Arc::new(common::FakeShell::default()),
        key: KEY.to_owned(),
        link: Arc::new(FakeLink::default()),
    }))
}

#[tokio::test]
async fn the_app_answers_nothing_without_the_window_key() {
    let site = app_site();
    let mut stranger = site.visitor();
    stranger.peer = HERE;
    let mut wrong = window(&site);
    wrong.cookie = "todohub_window=guess".into();
    let mut away = window(&site);
    away.peer = common::LAN;
    for visitor in [&mut stranger, &mut wrong, &mut away] {
        for path in ["/", "/login", "/setup", "/app.css", "/healthz", "/version"] {
            assert_eq!(
                visitor.get(path).await.status,
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn the_window_is_signed_in_only_after_the_first_login() {
    let site = app_site();
    let mut visitor = window(&site);
    assert_eq!(visitor.get("/").await.location(), "/setup");
    let code = site.code();
    let done = visitor
        .post(
            "/setup",
            &[
                ("code", &code),
                ("password", common::PASSWORD),
                ("repeat", common::PASSWORD),
            ],
        )
        .await;
    assert_eq!(done.status, StatusCode::SEE_OTHER);
    // A new window, with no session cookie.
    let mut visitor = window(&site);
    let page = visitor.get("/").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(visitor.get("/login").await.location(), "/");
    let settings = visitor.get("/settings").await.body;
    assert!(settings.contains("Sync") && settings.contains("/settings/sync"));
    assert!(!settings.contains("Sign out") && !settings.contains("/settings/pcs"));
}

#[tokio::test]
async fn the_app_connects_and_disconnects_under_settings() {
    let site = app_site();
    let mut visitor = window(&site);
    let code = site.code();
    visitor
        .post(
            "/setup",
            &[
                ("code", &code),
                ("password", common::PASSWORD),
                ("repeat", common::PASSWORD),
            ],
        )
        .await;
    // The claim's session cookie took the place of the window's in this small browser.
    let mut visitor = window(&site);
    let form = [
        ("address", "http://box.local:20190"),
        ("code", "bad"),
        ("name", "Desk"),
    ];
    let refused = visitor.post("/settings/sync", &form).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused.body.contains("That code is not right."));
    let form = [
        ("address", "http://box.local:20190"),
        ("code", "good"),
        ("name", "Desk"),
    ];
    let done = visitor.post("/settings/sync", &form).await;
    assert_eq!(done.location(), "/settings", "{}", done.body);
    let settings = visitor.get("/settings").await.body;
    assert!(settings.contains("http://box.local:20190") && settings.contains("Disconnect"));
    visitor.post("/settings/sync/disconnect", &[]).await;
    assert!(!visitor.get("/settings").await.body.contains("Disconnect"));
}

#[tokio::test]
async fn a_new_password_ends_a_waiting_pairing_code() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let code = code_from(&mut owner).await;
    let changed = owner
        .post(
            "/settings/password",
            &[
                ("current", common::PASSWORD),
                ("password", "another long phrase"),
                ("repeat", "another long phrase"),
            ],
        )
        .await;
    assert_eq!(changed.location(), "/settings?saved=password");
    let mut pc = site.visitor();
    let late = api(&mut pc, "/api/pair", None, &pair_body(&code)).await;
    assert_eq!(late.status, StatusCode::UNAUTHORIZED);
}
