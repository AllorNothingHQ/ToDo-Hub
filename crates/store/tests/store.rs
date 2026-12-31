use jiff::civil::{Date, date, time};
use todo_hub_core::{Priority, Repeat};
use todo_hub_store::{Store, TaskData};

const TODAY: Date = date(2027, 1, 5);

fn open() -> (tempfile::TempDir, Store) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(&folder.path().join("todo.db")).unwrap();
    (folder, store)
}

fn titled(title: &str) -> TaskData {
    TaskData {
        title: title.to_owned(),
        ..TaskData::default()
    }
}

#[test]
fn a_task_is_kept_after_reopening() {
    let (folder, store) = open();
    let list = store.add_list("Errands").unwrap();
    let data = TaskData {
        list_id: Some(list),
        title: "Buy milk".into(),
        notes: "Two litres".into(),
        priority: Priority::High,
        due_date: Some(TODAY),
        due_time: Some(time(9, 0, 0, 0)),
        repeat: Repeat::parse("every week"),
        tags: vec!["shop".into()],
    };
    let id = store.add_task(&data).unwrap();
    drop(store);
    let store = Store::open(&folder.path().join("todo.db")).unwrap();
    assert_eq!(store.task(&id).unwrap().unwrap().data, data);
    assert_eq!(store.open_tasks().unwrap().len(), 1);
}

#[test]
fn every_changed_field_keeps_its_time_and_older_values() {
    let (_folder, store) = open();
    let id = store.add_task(&titled("First")).unwrap();
    store.update_task(&id, &titled("Second")).unwrap();
    store.update_task(&id, &titled("Second")).unwrap();
    let titles = store.history(&id, "title").unwrap();
    assert_eq!(titles.len(), 2, "an unchanged value is not a change");
    assert_eq!(titles[0].value, "\"First\"");
    assert_eq!(titles[1].value, "\"Second\"");
    assert!(titles[1].at > titles[0].at);
    assert!(!titles[1].device.is_empty());
    assert_eq!(store.history(&id, "notes").unwrap().len(), 1);
}

#[test]
fn deleted_things_are_remembered_as_deleted() {
    let (_folder, store) = open();
    let list = store.add_list("Garden").unwrap();
    let data = TaskData {
        list_id: Some(list.clone()),
        ..titled("Dig")
    };
    let id = store.add_task(&data).unwrap();
    store.delete_list(&list).unwrap();
    assert!(store.lists().unwrap().is_empty());
    assert_eq!(store.task(&id).unwrap().unwrap().data.list_id, None);
    store.delete_task(&id).unwrap();
    assert!(store.task(&id).unwrap().is_none());
    assert!(store.open_tasks().unwrap().is_empty());
    assert_eq!(store.history(&id, "deleted_at").unwrap().len(), 1);
}

fn daily(store: &Store) -> String {
    let data = TaskData {
        due_date: Some(TODAY),
        repeat: Repeat::parse("every day"),
        ..titled("Water")
    };
    store.add_task(&data).unwrap()
}

#[test]
fn ticking_a_repeating_task_makes_the_next_one_once() {
    let (_folder, store) = open();
    let id = daily(&store);
    store.set_done(&id, true, TODAY).unwrap();
    store.set_done(&id, true, TODAY).unwrap();
    let open = store.open_tasks().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].data.due_date, Some(date(2027, 1, 6)));
    assert_eq!(store.done_tasks(10).unwrap()[0].id, id);

    let next = open[0].id.clone();
    store.set_done(&id, false, TODAY).unwrap();
    let open = store.open_tasks().unwrap();
    assert_eq!(open.len(), 1, "the untouched next one goes away");
    assert_eq!(open[0].id, id);

    store.set_done(&id, true, TODAY).unwrap();
    assert_eq!(store.open_tasks().unwrap()[0].id, next, "and comes back");
}

#[test]
fn unticking_keeps_a_next_task_that_was_edited() {
    let (_folder, store) = open();
    let id = daily(&store);
    store.set_done(&id, true, TODAY).unwrap();
    let mut next = store.open_tasks().unwrap().remove(0);
    next.data.notes = "Use the blue can".into();
    store.update_task(&next.id, &next.data).unwrap();
    store.set_done(&id, false, TODAY).unwrap();
    assert_eq!(store.open_tasks().unwrap().len(), 2);
}

#[test]
fn a_claim_saves_only_while_there_is_no_password() {
    let (_folder, store) = open();
    store.ensure_first_user("sample").unwrap();
    store.ensure_first_user("other").unwrap();
    let user = store.unclaimed_user("sample").unwrap().unwrap();
    assert_eq!(user.username, "sample");
    assert!(store.claim(&user.id, "hash-one").unwrap());
    assert!(!store.claim(&user.id, "hash-two").unwrap());
    assert!(store.unclaimed_user("sample").unwrap().is_none());
    let found = store.user_by_name("SAMPLE").unwrap().unwrap();
    assert_eq!(found.password_hash, "hash-one");
}

#[test]
fn sessions_expire_and_a_reset_ends_them() {
    let (_folder, store) = open();
    store.ensure_first_user("sample").unwrap();
    let user = store.unclaimed_user("sample").unwrap().unwrap();
    store.claim(&user.id, "hash").unwrap();
    store.add_session("a", &user.id, "hash", i64::MAX).unwrap();
    store.add_session("b", &user.id, "hash", i64::MAX).unwrap();
    store.add_session("old", &user.id, "hash", 1).unwrap();
    assert!(store.session_user("a").unwrap().is_some());
    assert!(store.session_user("old").unwrap().is_none());
    store.end_other_sessions(&user.id, "a").unwrap();
    assert!(store.session_user("b").unwrap().is_none());
    store.unclaim("sample").unwrap();
    assert!(store.session_user("a").unwrap().is_none());
    assert!(store.unclaimed_user("sample").unwrap().is_some());
}

#[test]
fn a_database_from_a_newer_version_is_refused() {
    let (folder, store) = open();
    drop(store);
    let path = folder.path().join("todo.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    drop(db);
    assert!(Store::open(&path).is_err());
}

#[test]
fn a_next_task_that_comes_back_has_the_new_values() {
    let (_folder, store) = open();
    let id = daily(&store);
    store.set_done(&id, true, TODAY).unwrap();
    let next = store.open_tasks().unwrap()[0].id.clone();
    store.set_done(&id, false, TODAY).unwrap();
    let mut data = store.task(&id).unwrap().unwrap().data;
    data.title = "Water the ferns".into();
    store.update_task(&id, &data).unwrap();
    store.set_done(&id, true, TODAY).unwrap();
    let open = store.open_tasks().unwrap();
    assert_eq!(
        (open[0].id.as_str(), open[0].data.title.as_str()),
        (next.as_str(), "Water the ferns")
    );
    // Restored is still untouched.
    store.set_done(&id, false, TODAY).unwrap();
    assert_eq!(store.open_tasks().unwrap().len(), 1);
}

#[test]
fn two_ticks_on_different_days_make_the_same_next_task() {
    let (_folder, store) = open();
    let id = daily(&store);
    store.set_done(&id, true, TODAY).unwrap();
    let first = store.open_tasks().unwrap()[0].id.clone();
    store.set_done(&id, false, TODAY).unwrap();
    store.set_done(&id, true, date(2027, 1, 9)).unwrap();
    let open = store.open_tasks().unwrap();
    assert_eq!(open[0].id, first);
    assert_eq!(open[0].data.due_date, Some(date(2027, 1, 10)));
}

#[test]
fn a_session_starts_only_for_the_password_that_was_checked() {
    let (_folder, store) = open();
    store.ensure_first_user("sample").unwrap();
    let user = store.unclaimed_user("sample").unwrap().unwrap();
    store.claim(&user.id, "old").unwrap();
    store.set_password(&user.id, "new").unwrap();
    assert!(
        !store
            .add_session("late", &user.id, "old", i64::MAX)
            .unwrap()
    );
    assert!(store.session_user("late").unwrap().is_none());
    assert!(!store.replace_password(&user.id, "old", "stale").unwrap());
    assert!(store.add_session("now", &user.id, "new", i64::MAX).unwrap());
}

/// A database of the version before the vault, with an own to-do and vault records it could not
/// show, opens with nothing lost.
#[test]
fn a_database_from_before_the_vault_opens_without_loss() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../migrations/0001.sql"))
        .unwrap();
    db.execute_batch(include_str!("../migrations/0002.sql"))
        .unwrap();
    db.execute_batch(
        "INSERT INTO tasks (id, title, notes) VALUES ('t1', 'kept', 'and its notes');
         INSERT INTO changes (entity, entity_id, field, value, at, device)
         VALUES ('tasks', 't1', 'title', '\"kept\"', 1, 'd'),
                ('vault_tasks', 'v1', 'note', '\"A.md\"', 2, 'pc'),
                ('vault_tasks', 'v1', 'state', '\"open\"', 2, 'pc'),
                ('vault_tasks', 'v1', 'text', '\"from the pc\"', 2, 'pc');
         PRAGMA user_version = 2;",
    )
    .unwrap();
    drop(db);

    let store = Store::open(&path).unwrap();
    let task = store.task("t1").unwrap().unwrap();
    assert_eq!(task.data.title, "kept");
    assert_eq!(task.data.notes, "and its notes");
    assert_eq!(store.history("t1", "title").unwrap().len(), 1);
    let vault = store.vault_tasks().unwrap();
    assert_eq!(vault.len(), 1);
    assert_eq!(vault[0].text, "from the pc");
}

#[test]
fn keeping_finds_drops_none_that_was_not_named() {
    let folder = tempfile::tempdir().unwrap();
    let store = todo_hub_store::Store::open(&folder.path().join("t.db")).unwrap();
    store
        .save_mail_account("a", "google", "someone@example.com", "x")
        .unwrap();
    let find = |n: i64| todo_hub_store::MailFind {
        id: format!("f{n:05}"),
        account_id: "a".into(),
        found_at: n,
        data: "{}".into(),
    };
    let finds: Vec<_> = (0..1001).map(find).collect();
    let cursor = todo_hub_store::MailCursor {
        validity: 1,
        last_uid: 1,
        days: 90,
        checked_at: 0,
    };
    store.keep_mail("a", "INBOX", cursor, &finds, &[]).unwrap();
    assert_eq!(store.mail_finds().unwrap().len(), 1001);
}

/// A database of the version before reminders opens with everything in it.
#[test]
fn a_database_from_before_reminders_opens_without_loss() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for migration in [
        include_str!("../migrations/0001.sql"),
        include_str!("../migrations/0002.sql"),
        include_str!("../migrations/0003.sql"),
        include_str!("../migrations/0004.sql"),
        include_str!("../migrations/0005.sql"),
        include_str!("../migrations/0006.sql"),
    ] {
        db.execute_batch(migration).unwrap();
    }
    db.execute_batch(
        "INSERT INTO tasks (id, title, notes, due_date) VALUES ('t1', 'kept', 'notes', '2027-01-05');
         INSERT INTO settings (name, value) VALUES ('theme', 'dark');
         INSERT INTO changes (entity, entity_id, field, value, at, device)
         VALUES ('tasks', 't1', 'due_date', '\"2027-01-05\"', 7, 'd');
         PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(db);

    let store = Store::open(&path).unwrap();
    assert_eq!(store.task("t1").unwrap().unwrap().data.title, "kept");
    assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
    assert_eq!(store.due_set_at("t1").unwrap(), Some(7));
    store.mark_reminded(&["a".into()], 1).unwrap();
    assert!(store.reminder_keys().unwrap().contains("a"));
}

/// SQLite before 3.54.0 can hand out leftover memory when it opens a crafted database and its
/// `-wal` file (RUSTSEC-2026-0459).
#[test]
fn the_built_in_sqlite_has_the_memory_fix() {
    assert!(
        rusqlite::version_number() >= 3_054_000,
        "{}",
        rusqlite::version()
    );
}
