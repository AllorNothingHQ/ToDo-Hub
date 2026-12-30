//! Copies of the database that change things on their own and then sync.

use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use jiff::civil::{Date, date};
use todo_hub_core::Repeat;
use todo_hub_store::{Record, Store, TaskData};

const TODAY: Date = date(2027, 1, 5);

struct Copy {
    folder: tempfile::TempDir,
    store: Store,
}

impl Copy {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("todo.db")).unwrap();
        Self { folder, store }
    }
}

impl std::ops::Deref for Copy {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

fn sync(pc: &Store, server: &Store) {
    for _ in 0..100 {
        let (request, sent) = pc.sync_request().unwrap();
        let answer = server.serve_sync(&request).unwrap();
        if !pc.finish_sync(&sent, &answer).unwrap() {
            return;
        }
    }
    panic!("sync does not end");
}

/// So that the next change is later than the last one, on whichever copy.
fn later() {
    sleep(Duration::from_millis(3));
}

fn titled(title: &str) -> TaskData {
    TaskData {
        title: title.to_owned(),
        ..TaskData::default()
    }
}

fn daily(store: &Store) -> String {
    let data = TaskData {
        due_date: Some(TODAY),
        repeat: Repeat::parse("every day"),
        ..titled("Water")
    };
    store.add_task(&data).unwrap()
}

fn edit(store: &Store, id: &str, change: impl FnOnce(&mut TaskData)) {
    let mut data = store.task(id).unwrap().unwrap().data;
    change(&mut data);
    store.update_task(id, &data).unwrap();
}

/// Both PCs and the server, after everyone has exchanged everything.
fn settle(a: &Copy, b: &Copy, server: &Copy) {
    sync(a, server);
    sync(b, server);
    sync(a, server);
    for copy in [b, server] {
        assert_eq!(copy.open_tasks().unwrap(), a.open_tasks().unwrap());
        assert_eq!(copy.done_tasks(100).unwrap(), a.done_tasks(100).unwrap());
        assert_eq!(copy.lists().unwrap(), a.lists().unwrap());
    }
}

fn three() -> (Copy, Copy, Copy) {
    (Copy::new(), Copy::new(), Copy::new())
}

#[test]
fn different_fields_both_stay_and_the_same_field_goes_to_the_later_one() {
    let (a, b, server) = three();
    let id = a.add_task(&titled("Start")).unwrap();
    settle(&a, &b, &server);

    edit(&a, &id, |data| data.title = "From A".into());
    later();
    edit(&b, &id, |data| {
        data.title = "From B".into();
        data.notes = "B notes".into();
    });
    later();
    edit(&a, &id, |data| data.tags = vec!["a".into()]);
    settle(&a, &b, &server);

    let data = server.task(&id).unwrap().unwrap().data;
    assert_eq!(data.title, "From B");
    assert_eq!(data.notes, "B notes");
    assert_eq!(data.tags, ["a"]);
    for copy in [&a, &b, &server] {
        let history: Vec<String> = copy
            .history(&id, "title")
            .unwrap()
            .into_iter()
            .map(|change| change.value)
            .collect();
        assert_eq!(history, ["\"Start\"", "\"From A\"", "\"From B\""]);
    }
}

#[test]
fn a_deleted_task_stays_deleted() {
    let (a, b, server) = three();
    let id = a.add_task(&titled("Old")).unwrap();
    settle(&a, &b, &server);
    a.delete_task(&id).unwrap();
    later();
    edit(&b, &id, |data| data.title = "Still editing".into());
    settle(&a, &b, &server);
    assert!(b.task(&id).unwrap().is_none());
    assert!(server.open_tasks().unwrap().is_empty());
}

#[test]
fn a_task_in_a_deleted_list_shows_in_the_inbox() {
    let (a, b, server) = three();
    let list = a.add_list("Garden").unwrap();
    settle(&a, &b, &server);
    a.delete_list(&list).unwrap();
    let data = TaskData {
        list_id: Some(list),
        ..titled("Dig")
    };
    let id = b.add_task(&data).unwrap();
    settle(&a, &b, &server);
    assert_eq!(a.task(&id).unwrap().unwrap().data.list_id, None);
    assert!(a.lists().unwrap().is_empty());
}

#[test]
fn ticking_on_both_sides_makes_one_next_task() {
    let (a, b, server) = three();
    let id = daily(&a);
    settle(&a, &b, &server);
    a.set_done(&id, true, TODAY).unwrap();
    later();
    b.set_done(&id, true, date(2027, 1, 7)).unwrap();
    settle(&a, &b, &server);
    let open = server.open_tasks().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(server.done_tasks(10).unwrap().len(), 1);
    assert_eq!(open[0].data.due_date, Some(date(2027, 1, 8)));
}

#[test]
fn a_persons_change_to_the_next_task_beats_one_made_by_a_later_tick() {
    let (a, b, server) = three();
    let id = daily(&a);
    settle(&a, &b, &server);
    a.set_done(&id, true, TODAY).unwrap();
    let next = a.open_tasks().unwrap()[0].id.clone();
    edit(&a, &next, |data| data.title = "Water the ferns".into());
    later();
    b.set_done(&id, true, TODAY).unwrap();
    settle(&a, &b, &server);
    let open = b.open_tasks().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].data.title, "Water the ferns");
}

#[test]
fn a_later_tick_wins_over_an_untick_and_keeps_the_series() {
    let (a, b, server) = three();
    let id = daily(&a);
    settle(&a, &b, &server);
    b.set_done(&id, true, TODAY).unwrap();
    b.set_done(&id, false, TODAY).unwrap();
    later();
    a.set_done(&id, true, TODAY).unwrap();
    settle(&a, &b, &server);
    assert_eq!(server.done_tasks(10).unwrap()[0].id, id);
    assert_eq!(server.open_tasks().unwrap().len(), 1);
}

#[test]
fn a_later_untick_wins_over_a_tick() {
    let (a, b, server) = three();
    let id = daily(&a);
    settle(&a, &b, &server);
    a.set_done(&id, true, TODAY).unwrap();
    later();
    b.set_done(&id, true, TODAY).unwrap();
    b.set_done(&id, false, TODAY).unwrap();
    settle(&a, &b, &server);
    let open = server.open_tasks().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, id);
}

#[test]
fn a_next_task_that_a_person_deleted_stays_deleted() {
    let (a, b, server) = three();
    let id = daily(&a);
    settle(&a, &b, &server);
    a.set_done(&id, true, TODAY).unwrap();
    let next = a.open_tasks().unwrap()[0].id.clone();
    a.delete_task(&next).unwrap();
    later();
    b.set_done(&id, true, TODAY).unwrap();
    settle(&a, &b, &server);
    assert!(server.open_tasks().unwrap().is_empty());
}

#[test]
fn a_lost_answer_is_sent_again_without_doubles() {
    let (a, _b, server) = three();
    let id = a.add_task(&titled("Once")).unwrap();
    let (request, _sent) = a.sync_request().unwrap();
    server.serve_sync(&request).unwrap();
    // The answer never arrives.
    sync(&a, &server);
    assert_eq!(server.history(&id, "title").unwrap().len(), 1);
    assert_eq!(a.history(&id, "title").unwrap().len(), 1);
    assert_eq!(server.open_tasks().unwrap().len(), 1);
    let (request, _) = a.sync_request().unwrap();
    assert!(request.changes.is_empty());
}

#[test]
fn a_server_restored_from_a_backup_gets_everything_back() {
    let (a, b, server) = three();
    a.add_task(&titled("Before the backup")).unwrap();
    settle(&a, &b, &server);
    let path = server.folder.path().join("todo.db");
    let backup = server.folder.path().join("backup.db");
    let Copy { folder, store } = server;
    drop(store);
    std::fs::copy(&path, &backup).unwrap();
    let server = Copy {
        store: Store::open(&path).unwrap(),
        folder,
    };

    a.add_task(&titled("From A, after")).unwrap();
    b.add_task(&titled("From B, after")).unwrap();
    server.add_task(&titled("On the server, fetched")).unwrap();
    settle(&a, &b, &server);

    let Copy { folder, store } = server;
    drop(store);
    restore(&backup, &path);
    let server = Copy {
        store: Store::open(&path).unwrap(),
        folder,
    };
    // New records take the line numbers the lost ones had.
    server.add_task(&titled("After the restore")).unwrap();
    sync(&a, &server);
    sync(&b, &server);
    sync(&a, &server);
    for copy in [&a, &b, &server] {
        assert_eq!(copy.open_tasks().unwrap().len(), 5);
    }
}

fn restore(backup: &Path, path: &Path) {
    for end in ["db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(end));
    }
    std::fs::copy(backup, path).unwrap();
}

#[test]
fn more_than_one_request_worth_of_changes_arrives() {
    let (a, b, server) = three();
    for number in 0..120 {
        a.add_task(&titled(&format!("Task {number}"))).unwrap();
    }
    let (request, _) = a.sync_request().unwrap();
    assert!(request.changes.len() <= 500);
    settle(&a, &b, &server);
    assert_eq!(b.open_tasks().unwrap().len(), 120);
}

fn record(entity: &str, field: &str, value: serde_json::Value) -> Record {
    Record {
        entity: entity.into(),
        id: "item-1".into(),
        field: field.into(),
        value,
        at: 1_800_000_000_000,
        device: "other-pc".into(),
        derived: false,
    }
}

fn send(server: &Store, changes: Vec<Record>) -> todo_hub_store::Result<()> {
    let pc = Copy::new();
    let (mut request, _) = pc.sync_request().unwrap();
    request.changes = changes;
    server.serve_sync(&request).map(drop)
}

#[test]
fn an_unknown_kind_is_kept_and_passed_on() {
    let (a, _b, server) = three();
    send(
        &server,
        vec![record("vault_tasks", "wanted_done", true.into())],
    )
    .unwrap();
    let (request, sent) = a.sync_request().unwrap();
    let answer = server.serve_sync(&request).unwrap();
    assert!(answer.changes.iter().any(|c| c.entity == "vault_tasks"));
    a.finish_sync(&sent, &answer).unwrap();
    assert_eq!(a.history("item-1", "wanted_done").unwrap().len(), 1);
    assert!(a.open_tasks().unwrap().is_empty());
}

#[test]
fn a_bad_record_is_refused_and_a_value_of_the_wrong_kind_is_not_shown() {
    let server = Copy::new();
    let mut far = record("tasks", "title", "x".into());
    far.at = i64::MAX;
    let mut slash = record("tasks", "title", "x".into());
    slash.id = "../x".into();
    let huge = record("tasks", "notes", "x".repeat(300_000).into());
    for bad in [far, slash, huge] {
        assert!(send(&server, vec![bad]).is_err());
    }
    send(&server, vec![record("tasks", "title", 7.into())]).unwrap();
    send(&server, vec![record("tasks", "priority", "high".into())]).unwrap();
    assert_eq!(server.task("item-1").unwrap().unwrap().data.title, "");
}

#[test]
fn stamps_follow_the_servers_clock_after_a_sync() {
    let pc = Copy::new();
    let (request, sent) = pc.sync_request().unwrap();
    let mut answer = Copy::new().serve_sync(&request).unwrap();
    answer.time += 3_600_000;
    pc.finish_sync(&sent, &answer).unwrap();
    let id = pc.add_task(&titled("Now")).unwrap();
    let at = pc.history(&id, "title").unwrap()[0].at;
    let local = jiff::Timestamp::now().as_millisecond();
    assert!(at - local > 3_500_000);
    assert!(pc.clock_offset().unwrap() > 3_500_000);
}

#[test]
fn a_database_from_session_3_opens_with_everything_in_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("todo.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../migrations/0001.sql"))
        .unwrap();
    db.execute_batch(
        "INSERT INTO settings VALUES ('device_id', 'old-device'), ('theme', 'dark');
         INSERT INTO users VALUES ('u', 'sample', 'hash', 'admin', 1, 1);
         INSERT INTO lists (id, name, created_at) VALUES ('l', 'Errands', 1000);
         INSERT INTO tasks (id, list_id, title, due_date, repeat, done_at, created_at)
             VALUES ('t', 'l', 'Water', '2027-01-05', 'day:1:0', 2000, 1000);
         INSERT INTO tasks (id, list_id, title, due_date, repeat, spawned_from, created_at)
             VALUES ('n', 'l', 'Water', '2027-01-06', 'day:1:0', 't', 2000);
         INSERT INTO changes (entity, entity_id, field, value, at, device) VALUES
             ('lists', 'l', 'name', '\"Errands\"', 1000, 'old-device'),
             ('tasks', 't', 'title', '\"Water\"', 1000, 'old-device'),
             ('tasks', 't', 'done_at', '2000', 2000, 'old-device'),
             ('tasks', 'n', 'title', '\"Water\"', 2001, 'old-device');",
    )
    .unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    drop(db);

    let store = Store::open(&path).unwrap();
    assert_eq!(store.lists().unwrap()[0].name, "Errands");
    assert_eq!(store.open_tasks().unwrap()[0].id, "n");
    assert_eq!(store.done_tasks(10).unwrap()[0].id, "t");
    assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
    assert!(store.user_by_name("sample").unwrap().is_some());
    assert_eq!(store.history("t", "title").unwrap()[0].device, "old-device");
    // Everything recorded so far goes to a server.
    assert_eq!(store.sync_request().unwrap().0.changes.len(), 4);
    // The next task was made by the program: untouched, so an untick still takes it away.
    store.set_done("t", false, TODAY).unwrap();
    assert_eq!(store.open_tasks().unwrap().len(), 1);
}

#[test]
fn a_device_token_is_found_by_its_hash_until_it_is_removed() {
    let server = Copy::new();
    server.add_device("Desk PC", "hash-1").unwrap();
    assert!(server.use_device("hash-1").unwrap());
    assert!(!server.use_device("hash-2").unwrap());
    let devices = server.devices().unwrap();
    assert_eq!(devices[0].name, "Desk PC");
    assert!(devices[0].last_used_at.is_some());
    server.remove_device(&devices[0].id).unwrap();
    assert!(!server.use_device("hash-1").unwrap());
}

#[test]
fn resetting_the_password_shuts_every_pc_out() {
    let server = Copy::new();
    server.ensure_first_user("admin").unwrap();
    server.add_device("Desk PC", "hash").unwrap();
    server.unclaim("admin").unwrap();
    assert!(server.devices().unwrap().is_empty());
    assert!(!server.use_device("hash").unwrap());
}
