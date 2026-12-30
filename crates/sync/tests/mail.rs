//! A connected PC gets what the server found in mail, and a decision counts on both.

mod common;

use common::{Pc, Server};
use todo_hub_mail::Rules;
use todo_hub_mail::fake::{Fake, invitation};
use todo_hub_server::Link;

const ADDRESS: &str = "someone@example.com";

fn found(store: &todo_hub_store::Store) -> usize {
    store.mail_finds().unwrap().len()
}

#[test]
fn finds_come_with_sync_and_decisions_count_on_both() {
    let secret = common::password().replace(' ', "");
    let fake = Fake::start();
    fake.account(ADDRESS, &secret);
    fake.put(
        ADDRESS,
        &invitation(
            "Sam <sam@example.org>",
            "u1",
            "Planning talk",
            1,
            0,
            "REQUEST",
        ),
    );
    let mut server = Server::with_mail(Rules::test(fake.address));
    server.post(
        "/accounts/mail",
        &[
            ("source", "google"),
            ("address", ADDRESS),
            ("password", &secret),
        ],
    );
    let pc = Pc::connected(&mut server, "Desk");

    let accounts = pc.store().mail_accounts().unwrap();
    assert!(accounts.len() == 1 && accounts[0].server && accounts[0].sealed.is_empty());
    assert_eq!(found(&pc.store()), 1);

    // Decided on the PC, seen on the server.
    let id = pc.store().mail_finds().unwrap()[0].id.clone();
    pc.store()
        .set_mail_choice(
            std::slice::from_ref(&id),
            &todo_hub_store::MailChoice {
                choice: "ignored".into(),
                ..Default::default()
            },
        )
        .unwrap();
    pc.sync();
    assert_eq!(
        server.store().mail_choices().unwrap()[&id].choice,
        "ignored"
    );
    assert!(!server.get("/upcoming").contains("Planning talk"));

    let account = server.store().mail_accounts().unwrap()[0].id.clone();
    server.post(&format!("/accounts/mail/{account}/remove"), &[]);
    pc.sync();
    assert_eq!(found(&pc.store()), 0);
    assert!(pc.store().mail_accounts().unwrap().is_empty());

    // Added again: the decision still holds.
    server.post(
        "/accounts/mail",
        &[
            ("source", "google"),
            ("address", ADDRESS),
            ("password", &secret),
        ],
    );
    pc.sync();
    assert_eq!(found(&pc.store()), 1);
    assert_eq!(pc.store().mail_choices().unwrap()[&id].choice, "ignored");
    pc.client.disconnect().unwrap();
    assert_eq!(found(&pc.store()), 0);
    assert!(pc.store().mail_accounts().unwrap().is_empty());
}
