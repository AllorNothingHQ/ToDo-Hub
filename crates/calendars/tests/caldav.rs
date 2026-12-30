//! The CalDAV client against a fake server with invented data.

use std::collections::HashMap;
use std::sync::LazyLock;

use todo_hub_calendars::fake::{Fake, Mode, password};
use todo_hub_calendars::{Client, Error, Fetched, Known, Read, Rules};

const ADDRESS: &str = "someone@example.com";
static PASSWORD: LazyLock<String> = LazyLock::new(password);

fn event(uid: &str, title: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{title}\r\nDTSTART;VALUE=DATE:20270105\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn fake() -> Fake {
    let fake = Fake::start();
    fake.account(ADDRESS, &PASSWORD);
    fake.calendar(ADDRESS, "home", "Home");
    fake.calendar(ADDRESS, "work", "Work");
    fake.put(ADDRESS, "home", "a.ics", &event("a", "Dentist"));
    fake
}

/// A fetch that has to go through.
fn fetch(client: &Client, known: &[Known]) -> Result<Vec<Fetched>, Error> {
    let found = todo_hub_calendars::fetch(client, known)?;
    match found.stopped {
        Some(error) => Err(error),
        None => Ok(found.calendars),
    }
}

fn client(fake: &Fake, password: &str) -> Client {
    Client::new(Rules::test(&fake.url()), ADDRESS, password)
}

/// What the next fetch is told about this one.
fn known(found: &[Fetched]) -> Vec<Known> {
    found
        .iter()
        .map(|calendar| Known {
            href: calendar.href.clone(),
            marker: calendar.marker.clone(),
            events: calendar
                .changed
                .iter()
                .map(|event| (event.href.clone(), event.etag.clone()))
                .collect::<HashMap<_, _>>(),
            records: HashMap::new(),
        })
        .collect()
}

fn titles(calendar: &Fetched) -> Vec<String> {
    calendar
        .changed
        .iter()
        .filter_map(|event| event.record.as_ref()?.main.as_ref())
        .map(|main| main.title.clone())
        .collect()
}

#[test]
fn fetches_calendars_and_then_only_what_changed() {
    let fake = fake();
    let client = client(&fake, &PASSWORD);
    let first = fetch(&client, &[]).unwrap();
    let names: Vec<_> = first.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Home", "Work"]);
    assert_eq!(titles(&first[0]), ["Dentist"]);

    fake.clear_log();
    let second = fetch(&client, &known(&first)).unwrap();
    assert!(
        second
            .iter()
            .all(|c| c.read == Read::Nothing && c.changed.is_empty())
    );
    assert!(
        fake.log()
            .iter()
            .all(|request| request.method == "PROPFIND")
    );

    fake.put(ADDRESS, "home", "b.ics", &event("b", "Haircut"));
    fake.put(ADDRESS, "home", "a.ics", &event("a", "Dentist moved"));
    let third = fetch(&client, &known(&first)).unwrap();
    let mut changed = titles(&third[0]);
    changed.sort();
    assert_eq!(changed, ["Dentist moved", "Haircut"]);
    assert_eq!(third[0].present.len(), 2);

    fake.remove(ADDRESS, "home", "a.ics");
    let fourth = fetch(&client, &known(&first)).unwrap();
    assert_eq!(fourth[0].present.len(), 1);
    assert!(!fourth[0].present.iter().any(|href| href.ends_with("a.ics")));
}

#[test]
fn only_read_requests_are_sent() {
    let fake = fake();
    fetch(&client(&fake, &PASSWORD), &[]).unwrap();
    let log = fake.log();
    assert!(!log.is_empty());
    for request in log {
        assert!(
            ["PROPFIND", "REPORT", "GET", "OPTIONS"].contains(&request.method.as_str()),
            "{}",
            request.method
        );
    }
}

/// The code has no way to write: none of the methods that change something is named in it.
#[test]
fn no_writing_method_is_in_the_code() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    for name in ["dav.rs", "fetch.rs"] {
        let text = std::fs::read_to_string(format!("{source}/{name}")).unwrap();
        for method in [
            "PUT",
            "POST",
            "DELETE",
            "PATCH",
            "MKCALENDAR",
            "MKCOL",
            "PROPPATCH",
            "MOVE",
            "COPY",
            "LOCK",
            "ACL",
        ] {
            assert!(
                !text.contains(&format!("\"{method}\"")),
                "{method} in {name}"
            );
            assert!(
                !text.contains(&format!("Method::{method}")),
                "{method} in {name}"
            );
        }
    }
}

#[test]
fn a_refused_password_a_dead_server_and_nonsense() {
    let fake = fake();
    let wrong = password();
    let refused = fetch(&client(&fake, &wrong), &[]).unwrap_err();
    assert_eq!(refused, Error::Refused);
    assert!(!refused.to_string().contains(&wrong));

    let gone = Client::new(Rules::test("http://127.0.0.1:9"), ADDRESS, &PASSWORD);
    assert_eq!(fetch(&gone, &[]).unwrap_err(), Error::Unreachable);

    for mode in [Mode::Garbage, Mode::Deep, Mode::Empty, Mode::Broken] {
        fake.mode(mode);
        let error = fetch(&client(&fake, &PASSWORD), &[]).unwrap_err();
        assert!(
            matches!(error, Error::Answer | Error::Status(500)),
            "{error:?}"
        );
        assert!(!error.to_string().contains(PASSWORD.as_str()));
    }
}

#[test]
fn a_partial_answer_gives_nothing_at_all() {
    let fake = fake();
    let client = client(&fake, &PASSWORD);
    for mode in [
        Mode::CutCalendars,
        Mode::NoCalendars,
        Mode::CutEvents,
        Mode::DeepHidden,
    ] {
        fake.mode(mode.clone());
        assert_eq!(fetch(&client, &[]).unwrap_err(), Error::Answer, "{mode:?}");
    }
}

#[test]
fn the_password_goes_nowhere_else() {
    let fake = fake();
    let foreign = Fake::start();
    for mode in [
        Mode::Redirect(format!("{}/", foreign.url())),
        Mode::Elsewhere(foreign.url()),
    ] {
        fake.mode(mode);
        let error = fetch(&client(&fake, &PASSWORD), &[]).unwrap_err();
        assert_eq!(error, Error::Foreign);
    }
    assert!(foreign.log().is_empty(), "the foreign server was asked");
}

#[test]
fn a_redirect_on_the_same_server_is_followed() {
    let fake = fake();
    fake.mode(Mode::Moved);
    assert_eq!(fetch(&client(&fake, &PASSWORD), &[]).unwrap().len(), 2);
}

#[test]
fn only_apple_hosts_over_https_are_apple() {
    let rules = Rules::default();
    for good in [
        "https://caldav.icloud.com/",
        "https://p42-caldav.icloud.com:443/1/calendars/",
        "https://icloud.com/x",
    ] {
        assert!(rules.allows(good), "{good}");
    }
    for bad in [
        "http://caldav.icloud.com/",
        "https://caldav.icloud.com:8443/",
        "https://caldav.icloud.com.example.org/",
        "https://evilicloud.com/",
        "https://someone@caldav.icloud.com/",
        "https://caldav.icloud.com./",
        "https://[::1]/",
        "//caldav.icloud.com/",
        "",
    ] {
        assert!(!rules.allows(bad), "{bad}");
    }
}

#[test]
fn a_fetch_that_breaks_off_hands_back_what_it_read_and_goes_on_from_there() {
    let fake = fake();
    for number in 0..120 {
        let name = format!("n{number:03}.ics");
        fake.put(ADDRESS, "home", &name, &event(&name, "Many"));
    }
    let client = client(&fake, &PASSWORD);
    // 121 events are three reads; the third one fails.
    fake.mode(Mode::BrokenAfter(2));
    let first = todo_hub_calendars::fetch(&client, &[]).unwrap();
    assert_eq!(first.stopped, Some(Error::Status(500)));
    let home = &first.calendars[0];
    assert_eq!(
        (home.read, home.changed.len(), home.present.len()),
        (Read::Part, 100, 0)
    );
    assert_eq!(first.calendars[1].read, Read::Nothing);

    fake.mode(Mode::Normal);
    fake.clear_log();
    let mut kept = known(&first.calendars);
    // A calendar that was not read to its end keeps no marker.
    kept.iter_mut().for_each(|calendar| calendar.marker = None);
    let second = fetch(&client, &kept).unwrap();
    assert_eq!(
        (
            second[0].read,
            second[0].changed.len(),
            second[0].present.len()
        ),
        (Read::All, 21, 121)
    );
}
