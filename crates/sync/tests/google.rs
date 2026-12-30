//! A connected PC hands a Google sign-in to its server, over HTTP on this computer.

mod common;

use common::{Pc, Server};
use serde_json::json;
use todo_hub_calendars::google::{Endpoints, sign_in};
use todo_hub_calendars::google_fake::Fake;
use todo_hub_server::Link;

const ADDRESS: &str = "someone@example.com";

/// The sign-in a person would do in the browser; returns what the app hands on.
fn signed_in(fake: &Fake) -> Vec<u8> {
    let (id, secret) = fake.client();
    let (send, receive) = std::sync::mpsc::channel();
    let running = sign_in(
        &Endpoints::test(&fake.url()),
        &id,
        &secret,
        std::time::Duration::from_secs(30),
        move |signed| {
            let signed = signed.expect("signed in");
            let _ = send.send(json!({
                "address": signed.address,
                "client_id": signed.credentials.client_id,
                "client_secret": signed.credentials.client_secret,
                "refresh_token": signed.credentials.refresh_token,
            }));
            Ok(())
        },
    )
    .unwrap();
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    agent.get(&running.url).call().unwrap();
    serde_json::to_vec(&receive.recv().unwrap()).unwrap()
}

fn pending_path(page: &str) -> String {
    let start = page.find("/accounts/pending/").expect("a waiting account");
    let rest = &page[start..];
    rest[..rest.find('"').unwrap()].to_owned()
}

#[test]
fn the_server_takes_a_google_sign_in_only_with_the_pcs_code() {
    let fake = Fake::start();
    fake.account(ADDRESS);
    let day = jiff::Zoned::now().date();
    fake.put(
        ADDRESS,
        ADDRESS,
        json!({"id": "e", "summary": "Dentist",
               "start": {"date": day.to_string()},
               "end": {"date": day.tomorrow().unwrap().to_string()}}),
    );
    let mut server = Server::with_google(Endpoints::test(&fake.url()));
    let pc = Pc::connected(&mut server, "Desk");

    let secret = signed_in(&fake);
    let code = pc.client.send_google(&secret).unwrap();
    assert_eq!(code.len(), 14);
    // The PC's token alone adds nothing.
    assert!(server.store().calendar_accounts().unwrap().is_empty());
    let page = server.get("/accounts");
    assert!(page.contains(ADDRESS) && !page.contains(&code));
    for hidden in fake.issued() {
        assert!(!page.contains(&hidden));
    }
    let path = pending_path(&page);
    fake.clear_log();
    let answer = server.post(&path, &[("code", "0000-0000-0000")]);
    assert!(answer.contains("not the code"), "{answer}");
    assert!(
        fake.log().is_empty(),
        "Google was asked before the code was right"
    );
    server.post(&path, &[("code", &code.to_lowercase())]);
    let accounts = server.store().calendar_accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(
        (accounts[0].source.as_str(), accounts[0].address.as_str()),
        ("google", ADDRESS)
    );
    for _ in 0..100 {
        if !server.store().calendar_records().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    pc.sync();
    let records: String = pc
        .store()
        .calendar_records()
        .unwrap()
        .into_iter()
        .map(|r| r.record)
        .collect();
    assert!(records.contains("Dentist"), "{records}");
    let there = pc.store().calendar_accounts().unwrap();
    assert!(there.len() == 1 && there[0].server && there[0].sealed.is_empty());

    // Five wrong codes drop a waiting account.
    pc.client.send_google(&secret).unwrap();
    let path = pending_path(&server.get("/accounts"));
    for _ in 0..5 {
        server.post(&path, &[("code", "0000-0000-0000")]);
    }
    assert!(!server.get("/accounts").contains("/accounts/pending/"));

    // Removed on the server: gone on the PC too.
    server.post(&format!("/accounts/{}/remove", accounts[0].id), &[]);
    pc.sync();
    assert!(pc.store().calendar_accounts().unwrap().is_empty());
}

#[test]
fn only_a_connected_pc_can_send_and_only_something_sealed() {
    let mut server = Server::with_google(Endpoints::default());
    let pc = Pc::connected(&mut server, "Desk");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .build()
        .into();
    let url = server.url();
    let status = agent
        .get(format!("{url}/api/google/offer"))
        .call()
        .unwrap()
        .status();
    assert_eq!(status.as_u16(), 401);
    let junk = json!({"id": "x", "key": "x", "nonce": "x", "sealed": "x"});
    let status = agent
        .post(format!("{url}/api/google"))
        .send_json(&junk)
        .unwrap()
        .status();
    assert_eq!(status.as_u16(), 401);
    // Words that are no sign-in are not taken.
    assert!(pc.client.send_google(b"{}").is_err());
    assert!(!server.get("/accounts").contains("/accounts/pending/"));
}

#[test]
fn a_full_queue_refuses_more_and_drops_nothing() {
    let fake = Fake::start();
    fake.account(ADDRESS);
    let mut server = Server::with_google(Endpoints::test(&fake.url()));
    let pc = Pc::connected(&mut server, "Desk");
    let secret = signed_in(&fake);
    for _ in 0..3 {
        pc.client.send_google(&secret).unwrap();
    }
    let first = pending_path(&server.get("/accounts"));
    let error = pc.client.send_google(&secret).unwrap_err();
    assert!(error.contains("already wait"), "{error}");
    assert_eq!(pending_path(&server.get("/accounts")), first);
}
