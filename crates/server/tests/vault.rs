//! The vault screen on a server: what it shows, and that a tick or note is only asked for.

mod common;

use axum::http::StatusCode;
use common::Site;
use jiff::civil::date;
use todo_hub_store::{Seen, Store, VaultInfo, VaultMeta, vault_task_id};

fn line(note: &str, text: &str, ord: u32) -> Seen {
    Seen {
        note: note.into(),
        heading: "Next".into(),
        text: text.into(),
        position: 0,
        equal: 1,
        ord,
        open: true,
        near: String::new(),
    }
}

/// As a PC with a vault would have synced it.
fn filled(site: &Site, writing: bool) -> Store {
    let store = Store::open(&site.folder.path().join("todo-hub.db")).unwrap();
    let lines = [
        line("Home/Shelves.md", "<img src=x onerror=alert(1)>", 1),
        line("Home/Shelves.md", "measure the wall", 2),
        line("Travel/Trip.md", "book the cabin", 1),
    ];
    store.save_scan("pc", false, &lines, &[]).unwrap();
    let info = VaultInfo { writing, unread: 1 };
    store.set_vault_info("pc", &info).unwrap();
    store
}

#[tokio::test]
async fn note_text_is_text_and_only_dated_or_starred_tasks_reach_today() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let empty = owner.get("/vault").await.body;
    assert!(empty.contains("Connect the Windows app"));
    let store = filled(&site, true);

    let page = owner.get("/vault").await.body;
    assert!(page.contains("&lt;img src=x") && !page.contains("<img src=x"));
    assert!(page.contains("3 open tasks in 2 notes"));
    assert!(page.contains("1 note could not be read"));
    let found = owner.get("/vault?q=cabin").await.body;
    assert!(found.contains("book the cabin") && !found.contains("measure the wall"));
    let home = owner.get("/vault?section=Home").await.body;
    assert!(home.contains("measure the wall") && !home.contains("book the cabin"));

    assert!(!owner.get("/").await.body.contains("measure the wall"));
    let id = vault_task_id("Home/Shelves.md", "Next", "measure the wall", 0);
    let starred = VaultMeta {
        starred: true,
        ..VaultMeta::default()
    };
    store.set_vault_meta(&id, &starred).unwrap();
    assert!(owner.get("/").await.body.contains("measure the wall"));

    let trip = vault_task_id("Travel/Trip.md", "Next", "book the cabin", 0);
    let dated = VaultMeta {
        due: Some(date(2099, 1, 1)),
        ..VaultMeta::default()
    };
    store.set_vault_meta(&trip, &dated).unwrap();
    assert!(owner.get("/upcoming").await.body.contains("book the cabin"));
    assert!(!owner.get("/").await.body.contains("book the cabin"));
}

#[tokio::test]
async fn a_tick_and_a_note_are_asked_for_and_wait_for_the_pc() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let store = filled(&site, true);
    let id = vault_task_id("Home/Shelves.md", "Next", "measure the wall", 0);

    let done = format!("/vault/{id}/done");
    owner.post(&done, &[("done", "1")]).await;
    let note = format!("/vault/{id}/note");
    owner.post(&note, &[("words", "one\r\n- [ ] two")]).await;
    let asked = store.vault_requests().unwrap();
    assert_eq!(asked.len(), 2);
    assert!(!asked[1].ask.words.contains(['\r', '\n']));
    assert!(owner.get("/vault").await.body.contains("Waiting for PC"));

    // Unticking takes the waiting tick back.
    owner.post(&done, &[("done", "0")]).await;
    let asked = store.vault_requests().unwrap();
    assert_eq!(asked[0].answer, Some(todo_hub_store::Answer::Cancelled));
}

#[tokio::test]
async fn with_writing_off_the_screen_says_so_and_takes_no_tick() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let store = filled(&site, false);
    let id = vault_task_id("Home/Shelves.md", "Next", "measure the wall", 0);
    assert!(
        owner
            .get("/vault")
            .await
            .body
            .contains("Changing notes is off")
    );
    let answer = owner
        .post(&format!("/vault/{id}/done"), &[("done", "1")])
        .await;
    assert_eq!(answer.status, StatusCode::CONFLICT);
    owner
        .post(&format!("/vault/{id}/note"), &[("words", "x")])
        .await;
    assert!(store.vault_requests().unwrap().is_empty());
    // A server has no vault settings to change.
    let settings = owner.post("/settings/vault/folder", &[]).await;
    assert_eq!(settings.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn one_vault_with_writing_off_is_said_even_if_another_writes() {
    let site = Site::new();
    let mut owner = site.claimed().await;
    let store = filled(&site, true);
    store
        .save_scan(
            "second",
            false,
            &[line("Work/Desk.md", "sort the desk", 1)],
            &[],
        )
        .unwrap();
    store
        .set_vault_info("second", &VaultInfo::default())
        .unwrap();
    let page = owner.get("/vault").await.body;
    assert!(page.contains("Changing notes is off for the greyed tasks"));
}
