//! A PC with an invented vault and a server, over HTTP on this computer.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Pc, Server, TODAY};
use todo_hub_server::Notes;
use todo_hub_store::{Answer, Asked, LineState, Store, VaultMeta, VaultTask};
use todo_hub_sync::Keeper;

const NOTE: &str = "# Next\r\n- [ ] fix the tap\r\n- [ ] call\r\n- [ ] call\r\n";

struct Home {
    vault: tempfile::TempDir,
    pc: Pc,
    keeper: Keeper,
}

impl Home {
    fn new(pc: Pc, notes: &[(&str, &str)]) -> Self {
        let vault = tempfile::tempdir().unwrap();
        for (path, content) in notes {
            let path = vault.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let keeper = Keeper::open(pc.folder.path(), Box::new(|| None))
            .unwrap()
            .quiet(Duration::ZERO);
        Self { vault, pc, keeper }
    }

    fn choose(&self, writing: bool) {
        self.keeper.set_folder(self.vault.path()).unwrap();
        self.keeper.save("", "", writing).unwrap();
        self.keeper.pass();
    }

    fn store(&self) -> Store {
        self.pc.store()
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(folder: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, into);
                } else {
                    into.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(self.vault.path(), &mut all);
        all
    }

    fn note(&self, path: &str) -> String {
        fs::read_to_string(self.vault.path().join(path)).unwrap()
    }

    fn set(&self, path: &str, content: &str) {
        fs::write(self.vault.path().join(path), content).unwrap();
    }
}

fn find(store: &Store, text: &str) -> VaultTask {
    store
        .vault_tasks()
        .unwrap()
        .into_iter()
        .find(|t| t.text == text)
        .unwrap_or_else(|| panic!("no vault task {text}"))
}

fn open_count(store: &Store) -> usize {
    store
        .vault_tasks()
        .unwrap()
        .iter()
        .filter(|t| t.state == LineState::Open)
        .count()
}

fn answers(store: &Store) -> Vec<Option<Answer>> {
    store
        .vault_requests()
        .unwrap()
        .into_iter()
        .map(|r| r.answer)
        .collect()
}

#[test]
fn a_tick_from_the_server_waits_for_the_pc_and_is_done_once() {
    let mut server = Server::new();
    let home = Home::new(
        Pc::connected(&mut server, "Desk"),
        &[
            ("Home/Kitchen.md", NOTE),
            ("_Templates/t.md", "- [ ] not listed\n"),
        ],
    );
    home.choose(true);
    home.pc.sync();

    // Only the task line, its heading and the note path go to the server.
    let there = find(&server.store(), "fix the tap");
    assert_eq!(there.note, "Home/Kitchen.md");
    assert_eq!(there.heading, "Next");
    assert_eq!(server.store().vault_tasks().unwrap().len(), 3);

    // The PC is off; the server takes the tick and a note, and they wait.
    server
        .store()
        .ask_vault(&there.id, Asked::Tick, "", TODAY)
        .unwrap()
        .unwrap();
    assert!(
        server
            .store()
            .ask_vault(&there.id, Asked::Tick, "", TODAY)
            .unwrap()
            .is_none(),
        "one tick waits, not two"
    );
    server
        .store()
        .ask_vault(&there.id, Asked::Note, "called\nthe shop", TODAY)
        .unwrap()
        .unwrap();
    assert_eq!(answers(&server.store()), [None, None]);

    let before = home.files();
    home.pc.sync();
    home.keeper.pass();
    assert_eq!(
        home.note("Home/Kitchen.md"),
        "# Next\r\n- [x] fix the tap\r\n  - Note 2027-01-05: called the shop\r\n- [ ] call\r\n- [ ] call\r\n"
    );
    let after = home.files();
    assert_eq!(after.len(), before.len());
    for (path, content) in &after {
        if !path.ends_with("Kitchen.md") {
            assert_eq!(before.get(path), Some(content));
        }
    }
    home.pc.sync();
    assert_eq!(
        answers(&server.store()),
        [Some(Answer::Done), Some(Answer::Done)]
    );
    assert_eq!(
        server.store().vault_task(&there.id).unwrap().unwrap().state,
        LineState::Done
    );

    // A server that forgot the answer does not get a second line.
    let request = home.store().vault_requests().unwrap()[1].clone();
    let db = rusqlite::Connection::open(home.pc.folder.path().join("todo-hub.db")).unwrap();
    db.execute("UPDATE vault_requests SET result = ''", [])
        .unwrap();
    drop(db);
    let written = home.files();
    home.keeper.pass();
    assert_eq!(home.files(), written);
    let now = home.store().vault_requests().unwrap();
    assert_eq!(
        now.iter().find(|r| r.id == request.id).unwrap().answer,
        Some(Answer::Done)
    );
}

#[test]
fn with_writing_off_or_a_line_that_changed_nothing_is_written() {
    let home = Home::new(Pc::new(), &[("n.md", NOTE)]);
    home.choose(false);
    let store = home.store();
    let tap = find(&store, "fix the tap");
    let was = home.files();
    store.ask_vault(&tap.id, Asked::Tick, "", TODAY).unwrap();
    home.keeper.pass();
    assert_eq!(home.files(), was);
    assert_eq!(answers(&store), [Some(Answer::Off)]);

    // Writing on again: the refused tick stays refused.
    home.keeper.save("", "", true).unwrap();
    home.keeper.pass();
    assert_eq!(home.files(), was);

    // A second equal line turns up before the tick is carried out.
    let call = find(&store, "call");
    store.ask_vault(&call.id, Asked::Tick, "", TODAY).unwrap();
    let changed = format!("{NOTE}- [ ] call\r\n");
    home.set("n.md", &changed);
    home.keeper.pass();
    assert_eq!(home.note("n.md"), changed);
    assert_eq!(answers(&store).last().unwrap(), &Some(Answer::Changed));

    // The line disappears.
    store.ask_vault(&tap.id, Asked::Note, "x", TODAY).unwrap();
    home.set("n.md", "# Next\r\n");
    home.keeper.pass();
    assert_eq!(home.note("n.md"), "# Next\r\n");
    assert_eq!(answers(&store).last().unwrap(), &Some(Answer::Changed));
}

#[test]
fn a_server_cannot_make_the_pc_write_elsewhere() {
    let home = Home::new(Pc::new(), &[("n.md", NOTE), ("_Templates/t.md", NOTE)]);
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("o.md");
    fs::write(&target, NOTE).unwrap();
    home.choose(true);
    let store = home.store();
    let tap = find(&store, "fix the tap");
    let was = home.files();

    // A forged row: the known task now points outside, and an unknown task points at a template.
    let db = rusqlite::Connection::open(home.pc.folder.path().join("todo-hub.db")).unwrap();
    db.execute(
        "UPDATE vault_tasks SET note = ?1 WHERE id = ?2",
        [&target.to_string_lossy().into_owned(), &tap.id],
    )
    .unwrap();
    let vault: String = tap.vault.clone();
    db.execute(
        "INSERT INTO vault_tasks (id, vault, note, heading, text, equal, state)
         VALUES ('forged', ?1, '_Templates/t.md', 'Next', 'fix the tap', 1, 'open')",
        [&vault],
    )
    .unwrap();
    drop(db);
    store.ask_vault("forged", Asked::Tick, "", TODAY).unwrap();
    store
        .ask_vault(&tap.id, Asked::Note, "note", TODAY)
        .unwrap();
    home.keeper.pass();

    assert_eq!(fs::read_to_string(&target).unwrap(), NOTE);
    assert_eq!(home.note("_Templates/t.md"), NOTE);
    // The known task is still the line this PC itself found.
    assert!(home.note("n.md").contains("Note 2027-01-05: note"));
    assert_eq!(home.files().len(), was.len());
}

#[test]
fn a_crash_after_the_write_does_not_write_again() {
    let home = Home::new(Pc::new(), &[("n.md", NOTE)]);
    home.choose(true);
    let store = home.store();
    let tap = find(&store, "fix the tap");
    let request = store
        .ask_vault(&tap.id, Asked::Note, "once", TODAY)
        .unwrap()
        .unwrap();
    home.keeper.pass();
    let written = home.note("n.md");
    // As if the answer had been lost with the program.
    let db = rusqlite::Connection::open(home.pc.folder.path().join("todo-hub.db")).unwrap();
    db.execute("UPDATE vault_requests SET result = ''", [])
        .unwrap();
    db.execute("UPDATE vault_journal SET result = ''", [])
        .unwrap();
    drop(db);
    home.keeper.pass();
    assert_eq!(home.note("n.md"), written);
    assert_eq!(answers(&store), [Some(Answer::Done)]);
    assert!(store.vault_journal(&request).unwrap().is_some());
}

#[test]
fn changes_show_up_dates_stay_and_an_unreadable_note_loses_nothing() {
    let home = Home::new(Pc::new(), &[("n.md", NOTE)]);
    home.choose(false);
    let store = home.store();
    let tap = find(&store, "fix the tap");
    let meta = VaultMeta {
        due: Some(TODAY),
        starred: true,
        ..VaultMeta::default()
    };
    store.set_vault_meta(&tap.id, &meta).unwrap();

    // Not UTF-8 for a moment: unknown, not gone.
    fs::write(home.vault.path().join("n.md"), b"\xff").unwrap();
    home.keeper.pass();
    home.keeper.pass();
    assert_eq!(find(&store, "fix the tap").state, LineState::Open);
    assert_eq!(home.keeper.status().unread.len(), 1);

    // Gone needs a second look: an editor may be half way through saving.
    home.set("n.md", "- [ ] new\n");
    home.keeper.pass();
    assert_eq!(find(&store, "fix the tap").state, LineState::Open);
    find(&store, "new");
    home.keeper.pass();
    assert_eq!(
        store.vault_task(&tap.id).unwrap().unwrap().state,
        LineState::Gone
    );

    // Back again, with its date.
    home.set("n.md", NOTE);
    home.keeper.pass();
    assert_eq!(find(&store, "fix the tap").meta, meta);

    // Ticked in the note.
    home.set("n.md", &NOTE.replace("[ ] fix", "[x] fix"));
    home.keeper.pass();
    assert_eq!(
        store.vault_task(&tap.id).unwrap().unwrap().state,
        LineState::Done
    );

    // A vault folder that is gone changes nothing.
    let open = open_count(&store);
    fs::remove_dir_all(home.vault.path()).unwrap();
    home.keeper.pass();
    home.keeper.pass();
    assert_eq!(open_count(&store), open);
    assert!(home.keeper.status().problem.is_some());

    // Disconnecting the vault takes its tasks off the screens.
    home.keeper.forget().unwrap();
    home.keeper.pass();
    assert_eq!(open_count(&store), 0);
}

#[test]
fn a_crash_and_then_an_edit_does_not_add_the_note_twice() {
    let home = Home::new(Pc::new(), &[("n.md", NOTE)]);
    home.choose(true);
    let store = home.store();
    let tap = find(&store, "fix the tap");
    store
        .ask_vault(&tap.id, Asked::Note, "once", TODAY)
        .unwrap();
    home.keeper.pass();
    let edited = format!("{}more\r\n", home.note("n.md"));
    home.set("n.md", &edited);
    let db = rusqlite::Connection::open(home.pc.folder.path().join("todo-hub.db")).unwrap();
    db.execute("UPDATE vault_requests SET result = ''", [])
        .unwrap();
    db.execute("UPDATE vault_journal SET result = ''", [])
        .unwrap();
    drop(db);
    home.keeper.pass();
    assert_eq!(home.note("n.md"), edited);
    assert_eq!(answers(&store), [Some(Answer::Done)]);
}

#[test]
fn equal_lines_that_moved_are_refused_and_stopping_clears_what_was_said() {
    let home = Home::new(Pc::new(), &[("n.md", "- [ ] call\n- [ ] x\n- [ ] call\n")]);
    fs::write(home.vault.path().join("odd.md"), b"\xff").unwrap();
    home.choose(true);
    let store = home.store();
    let second = store
        .vault_tasks()
        .unwrap()
        .into_iter()
        .filter(|t| t.text == "call")
        .nth(1)
        .unwrap();
    store.ask_vault(&second.id, Asked::Tick, "", TODAY).unwrap();
    home.set("n.md", "- [ ] x\n- [ ] call\n- [ ] call\n");
    home.keeper.pass();
    assert_eq!(home.note("n.md"), "- [ ] x\n- [ ] call\n- [ ] call\n");
    assert_eq!(answers(&store), [Some(Answer::Changed)]);

    // Only how many notes were not read is synced, never their names.
    let (request, _) = store.sync_request().unwrap();
    assert!(
        request
            .changes
            .iter()
            .all(|r| !r.value.to_string().contains("odd.md"))
    );
    assert_eq!(store.vaults().unwrap().values().next().unwrap().unread, 1);
    home.keeper.forget().unwrap();
    home.keeper.pass();
    let info = store.vaults().unwrap().into_values().next().unwrap();
    assert_eq!((info.unread, info.writing), (0, false));
}
