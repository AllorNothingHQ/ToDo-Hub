//! The IMAP client against a fake server: what it asks, that it changes nothing, and what it
//! makes of a bad server. All data is invented.

use std::sync::{Arc, LazyLock};

use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use todo_hub_mail::fake::{Fake, Mode, letter, password};
use todo_hub_mail::{Cursor, Error, Rules, Session, Source, read_folder};

const ADDRESS: &str = "someone@example.com";
/// Invented for each run.
static PASSWORD: LazyLock<String> = LazyLock::new(password);

fn fake() -> Fake {
    let fake = Fake::start();
    fake.account(ADDRESS, &PASSWORD);
    fake
}

fn mail(number: u32) -> String {
    letter("a@example.org", &format!("Mail {number}"), "Hello.")
}

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Reads the inbox and returns the subjects and the cursor to keep.
fn read(fake: &Fake, known: Option<Cursor>, days: u32) -> Result<(Vec<String>, Cursor), Error> {
    let mut session = Session::open(
        Source::Google,
        ADDRESS,
        &PASSWORD,
        &Rules::test(fake.address),
    )?;
    let mut subjects = Vec::new();
    let mut cursor = known;
    read_folder(
        &mut session,
        "INBOX",
        known,
        days,
        now(),
        &mut |mails, next| {
            for mail in mails {
                let text = String::from_utf8_lossy(&mail).into_owned();
                let line = text.lines().find(|l| l.starts_with("Subject:")).unwrap();
                subjects.push(line["Subject: ".len()..].to_owned());
            }
            cursor = Some(next);
            true
        },
    )?;
    session.logout();
    Ok((subjects, cursor.unwrap()))
}

#[test]
fn only_reading_is_asked_and_nothing_changes() {
    let fake = fake();
    for number in 1..=45 {
        fake.put(ADDRESS, &mail(number));
    }
    let before = fake.mailboxes();
    let (subjects, cursor) = read(&fake, None, 90).unwrap();
    assert_eq!(subjects.len(), 45);
    assert_eq!(cursor.last_uid, 45);
    assert_eq!(
        fake.mailboxes(),
        before,
        "a mail was marked, moved or deleted"
    );

    let commands = fake.commands();
    let allowed = |c: &String| {
        c == "LOGIN"
            || c == "LOGOUT"
            || c == "EXAMINE \"INBOX\""
            || c.starts_with("UID SEARCH SINCE ")
            || c.starts_with("UID SEARCH UID ")
            || (c.starts_with("UID FETCH ") && c.ends_with("(UID BODY.PEEK[]<0.2097152>)"))
    };
    assert!(commands.iter().all(allowed), "{commands:?}");
    assert!(commands.len() > 45);
}

#[test]
fn the_first_look_goes_back_only_so_far_and_then_only_new_mail_is_read() {
    let fake = fake();
    fake.put_in(ADDRESS, "INBOX", &mail(1), 200);
    fake.put_in(ADDRESS, "INBOX", &mail(2), 40);
    let (subjects, cursor) = read(&fake, None, 90).unwrap();
    assert_eq!(subjects, ["Mail 2"]);

    // `n:*` names the last mail again; it is not read twice.
    let (subjects, cursor) = read(&fake, Some(cursor), 90).unwrap();
    assert!(subjects.is_empty(), "{subjects:?}");

    fake.put(ADDRESS, &mail(3));
    let (subjects, cursor) = read(&fake, Some(cursor), 90).unwrap();
    assert_eq!(subjects, ["Mail 3"]);

    // Looking further back reads that far again.
    let (subjects, _) = read(&fake, Some(cursor), 365).unwrap();
    assert_eq!(subjects.len(), 3);
}

#[test]
fn a_renumbered_mailbox_gives_only_recent_mail_again() {
    let fake = fake();
    fake.put_in(ADDRESS, "INBOX", &mail(1), 40);
    let (_, cursor) = read(&fake, None, 90).unwrap();
    fake.put(ADDRESS, &mail(2));
    fake.renumber(ADDRESS);
    let (subjects, after) = read(&fake, Some(cursor), 90).unwrap();
    assert_eq!(subjects, ["Mail 2"]);
    assert_ne!(after.validity, cursor.validity);
}

#[test]
fn a_bad_password_a_dead_server_and_nonsense_are_errors() {
    let fake = fake();
    fake.put(ADDRESS, &mail(1));
    let rules = Rules::test(fake.address);
    let refused = Session::open(Source::Google, ADDRESS, &password(), &rules);
    assert_eq!(refused.err(), Some(Error::Refused));
    let unsendable = Session::open(
        Source::Google,
        ADDRESS,
        &format!("{}\r\nt9 LOGOUT", password()),
        &rules,
    );
    assert_eq!(unsendable.err(), Some(Error::Unusable));
    for (mode, error) in [
        (Mode::Down, Error::Unreachable),
        (Mode::Busy, Error::Busy),
        (Mode::Huge, Error::Answer),
    ] {
        fake.mode(mode);
        assert_eq!(read(&fake, None, 90).err(), Some(error), "{mode:?}");
    }
    fake.mode(Mode::Nonsense);
    // A fetch that says nothing of use gives no mail, and breaks nothing.
    assert!(read(&fake, None, 90).is_ok_and(|(subjects, _)| subjects.is_empty()));
}

#[test]
fn an_apple_mailbox_is_also_tried_by_its_name() {
    let fake = Fake::start();
    fake.account("someone", &PASSWORD);
    let rules = Rules::test(fake.address);
    assert!(Session::open(Source::Apple, "someone@icloud.com", &PASSWORD, &rules).is_ok());
    assert!(Session::open(Source::Google, "someone@icloud.com", &PASSWORD, &rules).is_err());
}

#[test]
fn the_password_goes_only_to_a_server_with_a_good_certificate() {
    let made = rcgen::generate_simple_self_signed(vec!["imap.example.com".to_owned()]).unwrap();
    let certificate = made.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)
        .unwrap();
    let fake = Fake::start_tls(Arc::new(config));
    fake.account(ADDRESS, &PASSWORD);
    let open = |roots: Vec<_>, name: &str| {
        let rules = Rules::test_tls(fake.address, roots, name);
        Session::open(Source::Google, ADDRESS, &PASSWORD, &rules).map(Session::logout)
    };
    open(vec![certificate.clone()], "imap.example.com").unwrap();
    assert_eq!(fake.commands(), ["LOGIN", "LOGOUT"]);
    // Another name, and a certificate nobody vouches for.
    assert_eq!(
        open(vec![certificate], "imap.example.net").err(),
        Some(Error::Certificate)
    );
    assert_eq!(
        open(Vec::new(), "imap.example.com").err(),
        Some(Error::Certificate)
    );
    assert_eq!(fake.commands(), ["LOGIN", "LOGOUT"], "something was sent");
}
