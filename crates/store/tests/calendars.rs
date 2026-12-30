//! Calendar data: keeping, removing, and what a connected PC gets. All data is invented.

use std::path::Path;

use todo_hub_store::{FetchedCalendar, FetchedEvent, Read, Store};

fn open(folder: &Path, name: &str) -> Store {
    Store::open(&folder.join(name)).unwrap()
}

fn calendar(href: &str, name: &str, events: &[(&str, &str, &str)]) -> FetchedCalendar {
    FetchedCalendar {
        href: href.into(),
        name: name.into(),
        marker: Some("1".into()),
        read: Read::All,
        removed: Vec::new(),
        present: events.iter().map(|e| e.0.into()).collect(),
        changed: events
            .iter()
            .map(|(href, etag, record)| FetchedEvent {
                href: (*href).into(),
                etag: (*etag).into(),
                uid: String::new(),
                record: Some((*record).into()),
            })
            .collect(),
    }
}

fn account(store: &Store, address: &str) -> String {
    account_of(store, "apple", address)
}

fn account_of(store: &Store, source: &str, address: &str) -> String {
    let id = store.calendar_account_id(source, address).unwrap();
    store
        .save_calendar_account(&id, source, address, "sealed-words")
        .unwrap();
    id
}

fn records(store: &Store) -> Vec<String> {
    let mut all: Vec<String> = store
        .calendar_records()
        .unwrap()
        .into_iter()
        .map(|r| r.record)
        .collect();
    all.sort();
    all
}

#[test]
fn a_fetch_adds_changes_and_removes() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    let other = account(&store, "other@example.com");
    store
        .apply_fetch(
            &id,
            &[
                calendar("/h/", "Home", &[("/h/a", "1", "one"), ("/h/b", "1", "two")]),
                calendar("/w/", "Work", &[("/w/a", "1", "three")]),
            ],
        )
        .unwrap();
    store
        .apply_fetch(
            &other,
            &[calendar("/h/", "Family", &[("/h/a", "1", "four")])],
        )
        .unwrap();
    assert_eq!(records(&store), ["four", "one", "three", "two"]);
    let calendars = store.calendars().unwrap();
    assert_eq!(calendars.len(), 3);
    assert!(calendars.iter().all(|c| c.shown));
    let colors: std::collections::HashSet<_> = calendars.iter().map(|c| c.color).collect();
    assert_eq!(colors.len(), 3);

    let known = store.known_calendars(&id).unwrap();
    assert_eq!(known.len(), 2);
    assert_eq!(known[0].events.len() + known[1].events.len(), 3);

    let rev = store.calendar_rev().unwrap();
    // Nothing changed: nothing new for a PC or a page.
    let mut same = calendar("/h/", "Home", &[]);
    same.read = Read::Nothing;
    let mut work = calendar("/w/", "Work", &[]);
    work.read = Read::Nothing;
    store.apply_fetch(&id, &[same, work.clone()]).unwrap();
    assert_eq!(store.calendar_rev().unwrap(), rev);

    // One event changed, one gone; the other calendar is gone too.
    let mut home = calendar("/h/", "Home", &[("/h/a", "2", "one moved")]);
    home.marker = Some("2".into());
    store.apply_fetch(&id, &[home]).unwrap();
    assert_eq!(records(&store), ["four", "one moved"]);
    assert_ne!(store.calendar_rev().unwrap(), rev);
}

#[test]
fn a_hidden_calendar_keeps_its_choice() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    let both = [calendar("/h/", "Home", &[("/h/a", "1", "one")])];
    store.apply_fetch(&id, &both).unwrap();
    let home = store.calendars().unwrap()[0].id.clone();
    store.set_calendar_choice(&home, false, 4).unwrap();
    store.apply_fetch(&id, &both).unwrap();
    let after = &store.calendars().unwrap()[0];
    assert_eq!(
        (after.id.as_str(), after.shown, after.color),
        (home.as_str(), false, 4)
    );
    assert!(records(&store).is_empty());
}

fn holds(folder: &Path, words: &str) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap_or_default();
        bytes
            .windows(words.len())
            .any(|part| part == words.as_bytes())
    })
}

#[test]
fn removing_an_account_leaves_nothing_of_it_in_the_files() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    store
        .apply_fetch(
            &id,
            &[calendar(
                "/h/",
                "Calendarname",
                &[("/h/a", "1", "appointment-words")],
            )],
        )
        .unwrap();
    assert!(holds(folder.path(), "appointment-words"));
    store.remove_calendar_account(&id).unwrap();
    assert!(store.calendar_accounts().unwrap().is_empty());
    assert!(store.calendars().unwrap().is_empty());
    for words in [
        "appointment-words",
        "sealed-words",
        "Calendarname",
        "someone@",
    ] {
        assert!(!holds(folder.path(), words), "{words}");
    }
    // A fetch that was still on its way writes nothing.
    store
        .apply_fetch(&id, &[calendar("/h/", "Home", &[("/h/a", "1", "late")])])
        .unwrap();
    assert!(records(&store).is_empty());
}

#[test]
fn a_connected_pc_gets_the_appointments_and_no_password() {
    let folder = tempfile::tempdir().unwrap();
    let server = open(folder.path(), "server.db");
    let pc = open(folder.path(), "pc.db");
    // The PC fetched one account the server has too, and one only it has.
    let shared = account(&pc, "Someone@example.com");
    let own = account(&pc, "only-pc@example.com");
    pc.apply_fetch(
        &shared,
        &[calendar("/h/", "Home", &[("/h/a", "1", "from pc")])],
    )
    .unwrap();
    pc.apply_fetch(&own, &[calendar("/p/", "Mine", &[("/p/a", "1", "mine")])])
        .unwrap();
    let id = account(&server, "someone@example.com");
    server
        .apply_fetch(
            &id,
            &[calendar("/h/", "Home", &[("/h/a", "1", "from server")])],
        )
        .unwrap();

    pc.apply_calendar_snapshot(&server.calendar_snapshot().unwrap())
        .unwrap();
    assert_eq!(records(&pc), ["from server", "mine"]);
    let accounts = pc.calendar_accounts().unwrap();
    assert_eq!(accounts.len(), 2);
    let theirs = accounts.iter().find(|a| a.server).unwrap();
    assert!(theirs.sealed.is_empty());
    assert_eq!(
        pc.mirrored_rev().unwrap(),
        Some(server.calendar_rev().unwrap())
    );
    assert!(!holds_in(folder.path(), "pc.db", "from pc"));

    // The server's account cannot be removed from the PC.
    pc.remove_calendar_account(&theirs.id).unwrap();
    assert_eq!(pc.calendar_accounts().unwrap().len(), 2);

    // Removed on the server: gone on the PC with the next look.
    server.remove_calendar_account(&id).unwrap();
    pc.apply_calendar_snapshot(&server.calendar_snapshot().unwrap())
        .unwrap();
    assert_eq!(records(&pc), ["mine"]);

    let id = account(&server, "someone@example.com");
    server
        .apply_fetch(&id, &[calendar("/h/", "Home", &[("/h/a", "1", "again")])])
        .unwrap();
    pc.apply_calendar_snapshot(&server.calendar_snapshot().unwrap())
        .unwrap();
    pc.drop_server_calendars().unwrap();
    assert_eq!(records(&pc), ["mine"]);
    assert_eq!(pc.mirrored_rev().unwrap(), None);
}

fn holds_in(folder: &Path, start: &str, words: &str) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(start)
            && std::fs::read(path)
                .unwrap_or_default()
                .windows(words.len())
                .any(|part| part == words.as_bytes())
    })
}

#[test]
fn a_choice_made_on_the_pc_reaches_the_server() {
    let folder = tempfile::tempdir().unwrap();
    let server = open(folder.path(), "server.db");
    let pc = open(folder.path(), "pc.db");
    let id = account(&server, "someone@example.com");
    server
        .apply_fetch(&id, &[calendar("/h/", "Home", &[("/h/a", "1", "one")])])
        .unwrap();
    pc.apply_calendar_snapshot(&server.calendar_snapshot().unwrap())
        .unwrap();
    let home = pc.calendars().unwrap()[0].id.clone();
    pc.set_calendar_choice(&home, false, 6).unwrap();
    let (request, sent) = pc.sync_request().unwrap();
    let answer = server.serve_sync(&request).unwrap();
    pc.finish_sync(&sent, &answer).unwrap();
    let there = &server.calendars().unwrap()[0];
    assert_eq!((there.shown, there.color), (false, 6));
    assert_eq!(
        answer.calendars.unwrap().rev,
        server.calendar_rev().unwrap()
    );
}

/// A database as session 5 left it, with things in it.
#[test]
fn a_session_five_database_opens_without_loss() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.db");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        for sql in [
            include_str!("../migrations/0001.sql"),
            include_str!("../migrations/0002.sql"),
            include_str!("../migrations/0003.sql"),
            include_str!("../migrations/0004.sql"),
        ] {
            db.execute_batch(sql).unwrap();
        }
        db.pragma_update(None, "user_version", 4).unwrap();
        db.execute_batch(
            r#"INSERT INTO tasks (id, title) VALUES ('t1', 'kept to-do');
            INSERT INTO vault_tasks (id, text, state) VALUES ('v1', 'kept line', 'open');
            INSERT INTO settings (name, value) VALUES ('theme', 'dark');
            INSERT INTO changes (entity, entity_id, field, value, at, device)
              VALUES ('calendar_choices', 'c1', 'color', '5', 10, 'other');"#,
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.open_tasks().unwrap()[0].data.title, "kept to-do");
    assert_eq!(store.vault_tasks().unwrap()[0].text, "kept line");
    assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
    let db = rusqlite::Connection::open(&path).unwrap();
    let color: i64 = db
        .query_row(
            "SELECT color FROM calendar_choices WHERE id = 'c1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(color, 5);
}

/// A database as session 6 left it, with an Apple account and what was read from it.
#[test]
fn a_session_six_database_opens_without_loss() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.db");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        for sql in [
            include_str!("../migrations/0001.sql"),
            include_str!("../migrations/0002.sql"),
            include_str!("../migrations/0003.sql"),
            include_str!("../migrations/0004.sql"),
            include_str!("../migrations/0005.sql"),
        ] {
            db.execute_batch(sql).unwrap();
        }
        db.pragma_update(None, "user_version", 5).unwrap();
        db.execute_batch(
            r#"INSERT INTO calendar_accounts (id, source, address, sealed, fetched_at)
              VALUES ('a1', 'apple', 'someone@example.com', 'sealed-words', 10);
            INSERT INTO calendars (id, account_id, href, name, marker)
              VALUES ('c1', 'a1', '/h/', 'Home', 'm1');
            INSERT INTO calendar_events (calendar_id, href, etag, record)
              VALUES ('c1', '/h/a', '1', 'one');"#,
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let account = &store.calendar_accounts().unwrap()[0];
    assert_eq!(account.address, "someone@example.com");
    assert_eq!(account.sealed, "sealed-words");
    assert_eq!(store.calendars().unwrap()[0].name, "Home");
    assert_eq!(records(&store), ["one"]);
}

#[test]
fn too_much_changes_nothing_and_keeps_the_account() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    store
        .apply_fetch(&id, &[calendar("/h/", "Home", &[("/h/a", "1", "one")])])
        .unwrap();
    let large = "x".repeat(60_000);
    let names: Vec<String> = (0..300).map(|n| format!("/h/{n}")).collect();
    let events: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), "1", large.as_str()))
        .collect();
    let found = [calendar("/h/", "Home", &events)];
    assert!(store.apply_fetch(&id, &found).is_err());
    let again = store.add_calendar_account(&id, "apple", "someone@example.com", "new", &found);
    assert!(again.is_err());
    assert_eq!(records(&store), ["one"]);
    assert_eq!(store.calendar_accounts().unwrap()[0].sealed, "sealed-words");
}

/// An Apple Account can use a Gmail address: the two are two accounts.
#[test]
fn accounts_of_two_kinds_with_one_address_stay_apart() {
    let folder = tempfile::tempdir().unwrap();
    let server = open(folder.path(), "server.db");
    let pc = open(folder.path(), "pc.db");
    let apple = account_of(&pc, "apple", "someone@example.com");
    let google = account_of(&pc, "google", "someone@example.com");
    assert_ne!(apple, google);
    assert_eq!(pc.calendar_accounts().unwrap().len(), 2);

    // The server has the Google one only: the Apple one stays on the PC.
    account_of(&server, "google", "Someone@example.com");
    pc.apply_calendar_snapshot(&server.calendar_snapshot().unwrap())
        .unwrap();
    let left = pc.calendar_accounts().unwrap();
    assert_eq!(left.len(), 2);
    assert!(left.iter().any(|a| !a.server && a.source == "apple"));
    assert!(left.iter().any(|a| a.server && a.source == "google"));
}

#[test]
fn only_what_is_named_as_gone_leaves_a_calendar_that_was_read_by_changes() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    let first = calendar("/h/", "Home", &[("a", "1", "one"), ("b", "1", "two")]);
    store.apply_fetch(&id, &[first]).unwrap();

    let mut changes = calendar("/h/", "Home", &[("c", "1", "three")]);
    changes.read = Read::Changes;
    changes.marker = Some("2".into());
    changes.present.clear();
    changes.removed = vec!["a".into(), "never-there".into()];
    store.apply_fetch(&id, &[changes]).unwrap();
    assert_eq!(records(&store), ["three", "two"]);
    let marker = store.known_calendars(&id).unwrap()[0].marker.clone();
    assert_eq!(marker.as_deref(), Some("2"));

    // Nothing but a new marker: kept, and nothing new for a PC or a page.
    let rev = store.calendar_rev().unwrap();
    let mut empty = calendar("/h/", "Home", &[]);
    empty.read = Read::Changes;
    empty.marker = Some("3".into());
    store.apply_fetch(&id, &[empty]).unwrap();
    assert_eq!(store.calendar_rev().unwrap(), rev);
    let marker = store.known_calendars(&id).unwrap()[0].marker.clone();
    assert_eq!(marker.as_deref(), Some("3"));
}

#[test]
fn a_fetch_that_did_not_finish_removes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let store = open(folder.path(), "a.db");
    let id = account(&store, "someone@example.com");
    store
        .apply_fetch(
            &id,
            &[
                calendar("/h/", "Home", &[("a", "1", "one")]),
                calendar("/w/", "Work", &[("w", "1", "work")]),
            ],
        )
        .unwrap();
    let mut part = calendar("/h/", "Home", &[("b", "1", "two")]);
    part.read = Read::Part;
    part.marker = Some("9".into());
    part.present.clear();
    let mut new = calendar("/n/", "New", &[]);
    new.read = Read::Part;
    store.apply_partial_fetch(&id, &[part, new]).unwrap();
    assert_eq!(records(&store), ["one", "two", "work"]);
    assert_eq!(store.calendars().unwrap().len(), 3);
    let known = store.known_calendars(&id).unwrap();
    let marker = |href: &str| {
        known
            .iter()
            .find(|c| c.href == href)
            .unwrap()
            .marker
            .clone()
    };
    assert_eq!(marker("/h/").as_deref(), Some("1"), "not read to the end");
    assert_eq!(marker("/n/"), None);
}

#[test]
fn a_session_7_database_opens_and_reads_its_events_again() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for sql in [
        include_str!("../migrations/0001.sql"),
        include_str!("../migrations/0002.sql"),
        include_str!("../migrations/0003.sql"),
        include_str!("../migrations/0004.sql"),
        include_str!("../migrations/0005.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    db.execute_batch(
        "PRAGMA user_version = 5;
         INSERT INTO calendar_accounts (id, source, address, sealed)
             VALUES ('a', 'apple', 'someone@example.com', 'sealed-words');
         INSERT INTO calendars (id, account_id, href, name, marker)
             VALUES ('c', 'a', '/h/', 'Home', '7');
         INSERT INTO calendar_events (calendar_id, href, etag, record)
             VALUES ('c', '/h/a', '3', 'one');",
    )
    .unwrap();
    drop(db);

    let store = Store::open(&path).unwrap();
    assert_eq!(records(&store), ["one"]);
    assert_eq!(store.calendar_accounts().unwrap()[0].sealed, "sealed-words");
    let known = store.known_calendars("a").unwrap();
    assert_eq!(known[0].marker, None);
    assert_eq!(known[0].events["/h/a"], "");
}
