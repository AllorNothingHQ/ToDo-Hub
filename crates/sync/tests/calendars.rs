//! A connected PC gets the server's appointments and fetches that account no more.

mod common;

use std::sync::LazyLock;

use common::{Pc, Server};
use todo_hub_calendars::Rules;
use todo_hub_calendars::fake::{Fake, password};
use todo_hub_server::Link;

const ADDRESS: &str = "someone@example.com";
static SECRET: LazyLock<String> = LazyLock::new(password);

fn event(title: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nSUMMARY:{title}\r\nDTSTART;VALUE=DATE:20270105\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn titles(pc: &Pc) -> String {
    pc.store()
        .calendar_records()
        .unwrap()
        .into_iter()
        .map(|r| r.record)
        .collect()
}

#[test]
fn appointments_come_with_sync_and_leave_with_the_account() {
    let fake = Fake::start();
    fake.account(ADDRESS, &SECRET);
    fake.calendar(ADDRESS, "home", "Home things");
    fake.put(ADDRESS, "home", "a.ics", &event("Dentist"));
    let mut server = Server::with_calendars(Rules::test(&fake.url()));
    server.post("/accounts", &[("address", ADDRESS), ("password", &SECRET)]);
    let pc = Pc::connected(&mut server, "Desk");

    assert!(titles(&pc).contains("Dentist"));
    let accounts = pc.store().calendar_accounts().unwrap();
    assert!(accounts.len() == 1 && accounts[0].server && accounts[0].sealed.is_empty());
    assert!(accounts[0].fetched_at.is_some());

    fake.put(ADDRESS, "home", "a.ics", &event("Dentist moved"));
    fake.clear_log();
    pc.client.refresh_calendars();
    assert!(!fake.log().is_empty(), "the server was not asked to fetch");
    pc.sync();
    assert!(titles(&pc).contains("Dentist moved"));

    let id = server.store().calendar_accounts().unwrap()[0].id.clone();
    server.post(&format!("/accounts/{id}/remove"), &[]);
    pc.sync();
    assert!(titles(&pc).is_empty());
    assert!(pc.store().calendar_accounts().unwrap().is_empty());

    server.post("/accounts", &[("address", ADDRESS), ("password", &SECRET)]);
    pc.sync();
    assert!(titles(&pc).contains("Dentist moved"));
    pc.client.disconnect().unwrap();
    assert!(titles(&pc).is_empty());
    assert!(pc.store().calendar_accounts().unwrap().is_empty());
}
