//! Two copies of the app and a server, talking over HTTP on this computer.

mod common;

use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use common::{Pc, Server, TODAY};
use todo_hub_core::Repeat;
use todo_hub_server::{DATABASE, Link};
use todo_hub_store::{Store, TaskData};
use todo_hub_sync::{Client, TokenStore};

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
