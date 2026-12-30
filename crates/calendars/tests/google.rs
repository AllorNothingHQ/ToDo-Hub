//! The Google client against a fake server with invented data.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::mpsc;
use std::time::Duration;

use jiff::civil::date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use todo_hub_calendars::google::{Credentials, Endpoints, Error, SCOPES, Signed, fetch, sign_in};
use todo_hub_calendars::google_fake::{Consent, Fake, Mode};
use todo_hub_calendars::{Fetched, Known, Read, Record, occurrences};

const ADDRESS: &str = "someone@example.com";
const HOME: &str = "home#group@example.com";

fn timed(id: &str, title: &str, start: &str, end: &str, zone: &str) -> Value {
    json!({"id": id, "summary": title,
           "start": {"dateTime": start, "timeZone": zone},
           "end": {"dateTime": end, "timeZone": zone}})
}

fn all_day(id: &str, title: &str, first: &str, after: &str) -> Value {
    json!({"id": id, "summary": title, "start": {"date": first}, "end": {"date": after}})
}

fn fake() -> Fake {
    let fake = Fake::start();
    fake.account(ADDRESS);
    fake.calendar(ADDRESS, HOME, "Home");
    fake.put(
        ADDRESS,
        HOME,
        all_day("dentist", "Dentist", "2027-01-05", "2027-01-06"),
    );
    fake
}

fn endpoints(fake: &Fake) -> Endpoints {
    Endpoints::test(&fake.url())
}

/// Asks a server for a page, as a browser does; returns its status line, `Location` and body.
fn browse(url: &str) -> (String, String, String) {
    let rest = url.strip_prefix("http://").expect("a plain address");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut stream = TcpStream::connect(host).expect("something listens");
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    let status = answer.lines().next().unwrap_or_default().to_owned();
    let location = answer
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .unwrap_or_default()
        .to_owned();
    let body = answer
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, location, body)
}

type Outcome = Result<(Credentials, String, Vec<Fetched>), Error>;

fn start(
    fake: &Fake,
    limit: Duration,
) -> (todo_hub_calendars::google::SignIn, mpsc::Receiver<Outcome>) {
    let (id, secret) = fake.client();
    let (send, receive) = mpsc::channel();
    let running = sign_in(&endpoints(fake), &id, &secret, limit, move |signed| {
        let _ = send.send(signed.map(|s: Signed| (s.credentials, s.address, s.calendars)));
        Ok(())
    })
    .unwrap();
    (running, receive)
}

/// Goes through the whole sign-in: the page at Google, then back to this computer.
fn signed_in(fake: &Fake) -> Credentials {
    let (running, outcome) = start(fake, Duration::from_secs(30));
    let (_, back, _) = browse(&running.url);
    let (status, _, page) = browse(&back);
    assert!(
        status.contains("200") && page.contains("Signed in"),
        "{page}"
    );
    let (credentials, address, calendars) = outcome
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(address, ADDRESS);
    assert!(calendars.iter().any(|c| c.href == HOME && c.name == "Home"));
    credentials
}

/// What a store would keep of the calendars, taking each fetch in as the server does.
#[derive(Default)]
struct Kept {
    markers: HashMap<String, Option<String>>,
    events: HashMap<String, HashMap<String, (String, Option<Record>)>>,
}

impl Kept {
    fn take(&mut self, found: &[Fetched]) {
        for calendar in found {
            let events = self.events.entry(calendar.href.clone()).or_default();
            match calendar.read {
                Read::Nothing => continue,
                Read::All => events.retain(|href, _| calendar.present.contains(href)),
                Read::Changes => events.retain(|href, _| !calendar.removed.contains(href)),
                Read::Part => {}
            }
            for event in &calendar.changed {
                events.insert(
                    event.href.clone(),
                    (event.etag.clone(), event.record.clone()),
                );
            }
            self.markers
                .insert(calendar.href.clone(), calendar.marker.clone());
        }
    }

    fn known(&self) -> Vec<Known> {
        self.events
            .iter()
            .map(|(href, events)| Known {
                href: href.clone(),
                marker: self.markers.get(href).cloned().flatten(),
                events: events
                    .iter()
                    .map(|(id, (etag, _))| (id.clone(), etag.clone()))
                    .collect(),
                records: events
                    .iter()
                    .filter_map(|(id, (_, record))| {
                        Some((id.clone(), serde_json::to_string(record.as_ref()?).ok()?))
                    })
                    .collect(),
            })
            .collect()
    }

    fn fetch(&mut self, fake: &Fake, credentials: &Credentials) -> Option<Error> {
        let looked = fetch(&endpoints(fake), credentials, &self.known()).unwrap();
        self.take(&looked.found.calendars);
        looked.found.stopped
    }

    /// `day title` or `day hh:mm title` of everything in January 2027, seen from Berlin.
    fn shown(&self) -> Vec<String> {
        let zone = TimeZone::get("Europe/Berlin").unwrap();
        let mut all: Vec<String> = self
            .events
            .values()
            .flat_map(HashMap::values)
            .filter_map(|(_, record)| record.as_ref())
            .flat_map(|record| occurrences(record, date(2027, 1, 1), date(2027, 1, 31), &zone))
            .map(|what| {
                let days = if what.first == what.last {
                    what.first.day().to_string()
                } else {
                    format!("{}-{}", what.first.day(), what.last.day())
                };
                match what.start {
                    Some(start) => format!("{days} {} {}", start.strftime("%H:%M"), what.title),
                    None => format!("{days} {}", what.title),
                }
            })
            .collect();
        all.sort();
        all
    }
}

#[test]
fn a_sign_in_asks_with_pkce_and_state_for_the_two_read_permissions() {
    let fake = fake();
    signed_in(&fake);
    let log = fake.log();
    let asked = &log.iter().find(|r| r.path == "/auth").unwrap().fields;
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["code_challenge"].len(), 43);
    assert_eq!(asked["scope"], SCOPES.join(" "));
    assert!(asked["scope"].split(' ').all(|s| s.ends_with(".readonly")));
    assert!(asked["state"].len() >= 32);
    assert!(asked["redirect_uri"].starts_with("http://127.0.0.1:"));
    // New at every sign-in.
    fake.clear_log();
    signed_in(&fake);
    let again = fake
        .log()
        .iter()
        .find(|r| r.path == "/auth")
        .unwrap()
        .fields
        .clone();
    assert_ne!(again["state"], asked["state"]);
    assert_ne!(again["code_challenge"], asked["code_challenge"]);
}

#[test]
fn a_wrong_state_is_turned_away_and_the_right_one_works_once() {
    let fake = fake();
    let (running, outcome) = start(&fake, Duration::from_secs(30));
    let (_, back, _) = browse(&running.url);
    let origin = back.split("/?").next().unwrap().to_owned();
    for wrong in [
        format!("{origin}/?code=x&state=invented"),
        format!("{origin}/?code=x"),
        format!("{origin}/favicon.ico"),
        format!("{origin}/"),
    ] {
        let (status, _, _) = browse(&wrong);
        assert!(!status.contains("200"), "{wrong}: {status}");
    }
    assert!(
        outcome.try_recv().is_err(),
        "a wrong answer ended the sign-in"
    );
    assert!(browse(&back).2.contains("Signed in"));
    outcome
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    // The listener is gone: the same address cannot be used again.
    let host = origin.strip_prefix("http://").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(TcpStream::connect(host).is_err());
}

#[test]
fn refused_missing_and_abandoned_sign_ins_say_so() {
    for (consent, expected) in [
        (Consent::No, Error::Refused),
        (Consent::OnlyOnePermission, Error::Permission),
    ] {
        let fake = fake();
        fake.consent(consent);
        let (running, outcome) = start(&fake, Duration::from_secs(30));
        let (_, back, _) = browse(&running.url);
        let (_, _, page) = browse(&back);
        assert!(!page.contains("Signed in"), "{page}");
        let error = outcome
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error, expected);
    }
    let fake = fake();
    let (running, outcome) = start(&fake, Duration::from_millis(300));
    assert_eq!(
        outcome.recv_timeout(Duration::from_secs(10)).unwrap().err(),
        Some(Error::TooLate)
    );
    let (_, back, _) = browse(&running.url);
    let host = back
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    assert!(TcpStream::connect(host).is_err(), "still listening");
    // Cancelled: nothing is reported.
    let (running, outcome) = start(&fake, Duration::from_secs(30));
    running.cancel();
    assert!(outcome.recv_timeout(Duration::from_secs(10)).is_err());
}

#[test]
fn days_times_zones_repeats_and_exceptions_land_right() {
    let fake = fake();
    let credentials = signed_in(&fake);
    let put = |event| fake.put(ADDRESS, HOME, event);
    put(all_day("trip", "Trip", "2027-01-08", "2027-01-11"));
    put(timed(
        "call",
        "Call",
        "2027-01-04T23:30:00-05:00",
        "2027-01-05T00:30:00-05:00",
        "America/New_York",
    ));
    let mut weekly = timed(
        "choir",
        "Choir",
        "2027-01-06T19:00:00+01:00",
        "2027-01-06T20:00:00+01:00",
        "Europe/Berlin",
    );
    weekly["recurrence"] = json!([
        "RRULE:FREQ=WEEKLY;COUNT=4",
        "EXDATE;TZID=Europe/Berlin:20270127T190000"
    ]);
    put(weekly);
    let mut moved = timed(
        "choir_13",
        "Choir moved",
        "2027-01-14T18:00:00+01:00",
        "2027-01-14T19:00:00+01:00",
        "Europe/Berlin",
    );
    moved["recurringEventId"] = json!("choir");
    moved["originalStartTime"] =
        json!({"dateTime": "2027-01-13T19:00:00+01:00", "timeZone": "Europe/Berlin"});
    put(moved);
    put(
        json!({"id": "choir_20", "recurringEventId": "choir", "status": "cancelled",
               "originalStartTime": {"dateTime": "2027-01-20T19:00:00+01:00", "timeZone": "Europe/Berlin"}}),
    );
    // Declined, only a working place, and cancelled: none of them shows.
    let mut no = all_day("no", "Declined", "2027-01-22", "2027-01-23");
    no["attendees"] = json!([{"self": true, "responseStatus": "declined"}]);
    put(no);
    let mut work = all_day("where", "Office", "2027-01-22", "2027-01-23");
    work["eventType"] = json!("workingLocation");
    put(work);
    put(json!({"id": "gone", "status": "cancelled"}));

    let mut kept = Kept::default();
    assert_eq!(kept.fetch(&fake, &credentials), None);
    assert_eq!(
        kept.shown(),
        [
            "14 18:00 Choir moved",
            "5 05:30 Call",
            "5 Dentist",
            "6 19:00 Choir",
            "8-10 Trip",
        ]
    );

    // Only changes are asked for now: a moved date on its own, without its series.
    fake.clear_log();
    let mut later = timed(
        "choir_6",
        "Choir late",
        "2027-01-06T21:00:00+01:00",
        "2027-01-06T22:00:00+01:00",
        "Europe/Berlin",
    );
    later["recurringEventId"] = json!("choir");
    later["originalStartTime"] =
        json!({"dateTime": "2027-01-06T19:00:00+01:00", "timeZone": "Europe/Berlin"});
    fake.put(ADDRESS, HOME, later);
    fake.delete(ADDRESS, HOME, "trip");
    assert_eq!(kept.fetch(&fake, &credentials), None);
    assert_eq!(
        kept.shown(),
        [
            "14 18:00 Choir moved",
            "5 05:30 Call",
            "5 Dentist",
            "6 21:00 Choir late"
        ]
    );
    let lists: Vec<_> = fake
        .log()
        .into_iter()
        .filter(|r| r.path.ends_with("/events"))
        .collect();
    assert!(!lists.is_empty() && lists.iter().all(|r| r.fields.contains_key("syncToken")));
    assert!(lists.iter().all(|r| r.fields["singleEvents"] == "false"));

    // A declined series keeps the date that was accepted on its own.
    let mut series = timed(
        "choir",
        "Choir",
        "2027-01-06T19:00:00+01:00",
        "2027-01-06T20:00:00+01:00",
        "Europe/Berlin",
    );
    series["recurrence"] = json!(["RRULE:FREQ=WEEKLY;COUNT=4"]);
    series["attendees"] = json!([{"self": true, "responseStatus": "declined"}]);
    fake.put(ADDRESS, HOME, series);
    assert_eq!(kept.fetch(&fake, &credentials), None);
    assert_eq!(
        kept.shown(),
        [
            "14 18:00 Choir moved",
            "5 05:30 Call",
            "5 Dentist",
            "6 21:00 Choir late"
        ]
    );
}

#[test]
fn pages_and_a_marker_that_is_too_old() {
    let fake = fake();
    let credentials = signed_in(&fake);
    for n in 10..30 {
        let id = format!("e{n}");
        fake.put(
            ADDRESS,
            HOME,
            all_day(&id, "Many", "2027-01-12", "2027-01-13"),
        );
    }
    fake.page_size(3);
    let mut kept = Kept::default();
    fake.clear_log();
    assert_eq!(kept.fetch(&fake, &credentials), None);
    assert_eq!(kept.shown().len(), 21);
    let paged = fake
        .log()
        .iter()
        .filter(|r| r.fields.contains_key("pageToken"))
        .count();
    assert!(paged >= 6, "{paged}");

    fake.delete(ADDRESS, HOME, "e10");
    fake.forget_markers();
    fake.clear_log();
    assert_eq!(kept.fetch(&fake, &credentials), None);
    assert_eq!(kept.shown().len(), 20);
    // Asked with the marker, then from the start.
    let lists: Vec<bool> = fake
        .log()
        .iter()
        .filter(|r| {
            r.path.ends_with("/events")
                && r.path.contains("home")
                && !r.fields.contains_key("pageToken")
        })
        .map(|r| r.fields.contains_key("syncToken"))
        .collect();
    assert_eq!(lists, [true, false]);
}

#[test]
fn trouble_gives_the_right_error_and_takes_nothing_away() {
    let fake = fake();
    let credentials = signed_in(&fake);
    let mut kept = Kept::default();
    assert_eq!(kept.fetch(&fake, &credentials), None);
    for (mode, expected) in [
        (Mode::Busy, Error::Busy(0)),
        (Mode::RateLimited, Error::Busy(0)),
        (Mode::ApiOff, Error::ApiOff),
        (Mode::Broken, Error::Status(500)),
        (Mode::Garbage, Error::Answer),
    ] {
        fake.mode(mode.clone());
        let error = fetch(&endpoints(&fake), &credentials, &kept.known()).err();
        assert_eq!(error, Some(expected), "{mode:?}");
    }
    let down = Endpoints::test("http://127.0.0.1:9");
    assert_eq!(
        fetch(&down, &credentials, &[]).err(),
        Some(Error::Unreachable)
    );

    // The second calendar's list fails: the first one is kept, the other one untouched.
    fake.mode(Mode::BrokenAfter(1));
    let mut fresh = Kept::default();
    assert_eq!(fresh.fetch(&fake, &credentials), Some(Error::Status(500)));
    assert_eq!(fresh.markers.len(), 1);

    fake.mode(Mode::Normal);
    fake.revoke(ADDRESS);
    let error = fetch(&endpoints(&fake), &credentials, &kept.known()).err();
    assert_eq!(error, Some(Error::SignInAgain));
    assert!(Error::SignInAgain.needs_person());
    assert!(Error::Permission.needs_person());
    assert_eq!(kept.shown(), ["5 Dentist"]);
}

#[test]
fn an_access_that_lost_a_permission_reads_nothing() {
    let fake = fake();
    let credentials = signed_in(&fake);
    fake.narrow(ADDRESS);
    fake.clear_log();
    let error = fetch(&endpoints(&fake), &credentials, &[]).err();
    assert_eq!(error, Some(Error::Permission));
    assert_eq!(fake.log().len(), 1, "the calendar was asked anyway");
}

#[test]
fn a_redirect_gets_no_secret_and_only_the_token_address_gets_a_post() {
    let fake = fake();
    let foreign = Fake::start();
    let credentials = signed_in(&fake);
    fake.mode(Mode::Redirect(format!("{}/token", foreign.url())));
    let error = fetch(&endpoints(&fake), &credentials, &[]).err();
    assert_eq!(error, Some(Error::Redirected));
    assert!(foreign.log().is_empty(), "the foreign server was asked");
    fake.mode(Mode::Normal);
    fake.clear_log();
    let mut kept = Kept::default();
    kept.fetch(&fake, &credentials);
    let log = fake.log();
    assert!(!log.is_empty());
    for request in log {
        match request.path.as_str() {
            "/token" => assert_eq!(request.method, "POST"),
            path => assert_eq!(request.method, "GET", "{path}"),
        }
    }
}

/// The code has one `POST`, to the token address, and no way to change anything.
#[test]
fn no_writing_method_is_in_the_code() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/google");
    let mut posts = 0;
    for name in ["mod.rs", "events.rs", "signin.rs"] {
        let text = std::fs::read_to_string(format!("{source}/{name}")).unwrap();
        posts += text.matches(".post(").count();
        for method in [
            ".put(",
            ".delete(",
            ".patch(",
            ".run(",
            "Method::",
            "http::Request",
        ] {
            assert!(!text.contains(method), "{method} in {name}");
        }
    }
    assert_eq!(posts, 1);
}

#[test]
fn only_googles_two_hosts_over_https_get_a_secret() {
    let google = Endpoints::default();
    for good in [
        "https://oauth2.googleapis.com/token",
        "https://www.googleapis.com/calendar/v3/users/me/calendarList",
        "https://www.googleapis.com:443/x",
    ] {
        assert!(google.allows(good), "{good}");
    }
    for bad in [
        "http://www.googleapis.com/x",
        "https://www.googleapis.com:8443/x",
        "https://www.googleapis.com.example.org/x",
        "https://evilgoogleapis.com/x",
        "https://someone@www.googleapis.com/x",
        "https://www.googleapis.com./x",
        "https://accounts.google.com/x",
        "//www.googleapis.com/x",
        "",
    ] {
        assert!(!google.allows(bad), "{bad}");
    }
}
