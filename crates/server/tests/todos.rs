mod common;

use axum::http::StatusCode;
use common::{Site, Visitor};

/// The id in the first link to a task whose text follows it.
fn id_of(page: &str, title: &str) -> String {
    let at = page.find(&format!(">{title}</a>")).expect(title);
    let link = &page[..at];
    let start = link.rfind("href=\"/tasks/").unwrap() + "href=\"/tasks/".len();
    link[start..].split(['?', '"']).next().unwrap().to_owned()
}

async fn add(visitor: &mut Visitor<'_>, text: &str) {
    let answer = visitor
        .post("/tasks", &[("text", text), ("back", "/lists")])
        .await;
    assert_eq!(answer.location(), "/lists", "{}", answer.body);
}

#[tokio::test]
async fn quick_entry_fills_today_upcoming_and_a_list() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    visitor.post("/lists", &[("name", "Errands")]).await;
    add(&mut visitor, "buy bread tomorrow 9:00 #errands").await;
    add(&mut visitor, "call home today @phone !high").await;
    add(&mut visitor, "old thing 2020-01-01").await;

    let today = visitor.get("/").await.body;
    assert!(today.contains("call home") && today.contains("High") && today.contains("phone"));
    assert!(today.contains("Overdue") && today.contains("old thing"));
    assert!(!today.contains("buy bread"));

    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("buy bread") && upcoming.contains("09:00"));
    assert!(upcoming.contains("Errands"));
    assert!(!upcoming.contains("call home"));

    let tagged = visitor.get("/tags/phone").await.body;
    assert!(tagged.contains("call home") && !tagged.contains("old thing"));
}

#[tokio::test]
async fn a_task_added_on_today_without_a_date_is_due_today() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    visitor
        .post(
            "/tasks",
            &[("text", "water"), ("back", "/"), ("today", "1")],
        )
        .await;
    assert!(visitor.get("/").await.body.contains("water"));
}

#[tokio::test]
async fn tick_untick_edit_and_delete() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    add(&mut visitor, "sweep today").await;
    let id = id_of(&visitor.get("/").await.body, "sweep");

    visitor
        .post(
            &format!("/tasks/{id}/done"),
            &[("done", "1"), ("back", "/")],
        )
        .await;
    let page = visitor.get("/").await.body;
    assert!(page.contains("Done today") && page.contains("checked"));
    visitor
        .post(
            &format!("/tasks/{id}/done"),
            &[("done", "0"), ("back", "/")],
        )
        .await;
    assert!(!visitor.get("/").await.body.contains("Done today"));

    let form = [
        ("title", "sweep the path"),
        ("notes", "with the wide broom"),
        ("list", ""),
        ("tags", "outside, weekly"),
        ("priority", "2"),
        ("date", "2030-05-04"),
        ("time", "08:15"),
        ("every", "2"),
        ("unit", "week"),
        ("back", "/upcoming"),
    ];
    let answer = visitor.post(&format!("/tasks/{id}"), &form).await;
    assert_eq!(answer.location(), "/upcoming", "{}", answer.body);
    let page = visitor.get("/upcoming").await.body;
    for word in [
        "sweep the path",
        "with the wide broom",
        "outside",
        "Medium",
        "08:15",
        "Every 2 weeks",
    ] {
        assert!(page.contains(word), "{word}");
    }
    let edit = visitor.get(&format!("/tasks/{id}")).await.body;
    assert!(edit.contains("value=\"2030-05-04\"") && edit.contains("value=\"08:15\""));

    visitor
        .post(&format!("/tasks/{id}/delete"), &[("back", "/upcoming")])
        .await;
    assert!(!visitor.get("/upcoming").await.body.contains("sweep"));
    assert_eq!(
        visitor.get(&format!("/tasks/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn lists_can_be_made_renamed_and_removed() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    let answer = visitor.post("/lists", &[("name", "Garden")]).await;
    let list = answer.location().to_owned();
    assert!(list.starts_with("/lists/"), "{list}");
    visitor
        .post(
            "/tasks",
            &[
                ("text", "dig"),
                ("list", &list["/lists/".len()..]),
                ("back", &list),
            ],
        )
        .await;
    assert!(visitor.get(&list).await.body.contains("dig"));
    visitor.post(&list, &[("name", "Yard")]).await;
    assert!(visitor.get(&list).await.body.contains("Yard"));
    visitor.post(&format!("{list}/delete"), &[]).await;
    assert_eq!(visitor.get(&list).await.status, StatusCode::NOT_FOUND);
    assert!(
        visitor.get("/lists").await.body.contains("dig"),
        "it moved to the Inbox"
    );
}

#[tokio::test]
async fn typed_text_is_never_read_as_html_and_back_stays_on_this_site() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    for back in [
        "https://elsewhere.test/",
        "//elsewhere.test",
        "/\\elsewhere.test",
    ] {
        let answer = visitor
            .post("/tasks", &[("text", "<img src=x> today"), ("back", back)])
            .await;
        assert_eq!(answer.location(), "/", "{back}");
    }
    let page = visitor.get("/").await.body;
    assert!(page.contains("&lt;img src=x&gt;") && !page.contains("<img src=x>"));
}

#[tokio::test]
async fn settings_save_the_time_zone_and_the_look() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    let answer = visitor
        .post(
            "/settings",
            &[("timezone", "Europe/Paris"), ("theme", "dark")],
        )
        .await;
    assert_eq!(answer.location(), "/settings", "{}", answer.body);
    let page = visitor.get("/settings").await.body;
    assert!(page.contains("value=\"Europe/Paris\"") && page.contains("data-theme=\"dark\""));
    let bad = visitor
        .post(
            "/settings",
            &[("timezone", "Nowhere/Town"), ("theme", "dark")],
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn styles_and_script_are_served() {
    let site = Site::new();
    let mut visitor = site.visitor();
    for (path, kind) in [("/app.css", "text/css"), ("/app.js", "text/javascript")] {
        let answer = visitor.get(path).await;
        assert!(
            answer.headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with(kind)
        );
    }
}

#[tokio::test]
async fn the_cancel_link_stays_on_this_site() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    add(&mut visitor, "sweep today").await;
    let id = id_of(&visitor.get("/").await.body, "sweep");
    // A browser drops the tab, which would leave "//elsewhere.test".
    let page = visitor
        .get(&format!("/tasks/{id}?back=%2F%09%2Felsewhere.test"))
        .await;
    assert!(!page.body.contains("elsewhere.test"));
}
