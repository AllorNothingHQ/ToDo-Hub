//! Mailboxes, the review screen and appointments from mail, against a fake server with invented
//! mail.

mod common;

use std::sync::LazyLock;

use common::{Site, Visitor};
use todo_hub_calendars::Rules as CalendarRules;
use todo_hub_calendars::fake::Fake as Calendars;
use todo_hub_mail::Rules;
use todo_hub_mail::fake::{Fake, Mode, hotel, invitation, letter, spoken, train};

static SECRET: LazyLock<String> =
    LazyLock::new(|| format!("appwords{}", std::process::id()).repeat(2));
const SAM: &str = "Sam Example <sam@example.org>";
const RAIL: &str = "Invented Rail <tickets@rail.example.com>";
const BOXES: [(&str, &str); 4] = [
    ("google", "one@example.com"),
    ("google", "two@example.com"),
    ("apple", "three@example.net"),
    ("apple", "four@example.net"),
];

fn mail_fake() -> Fake {
    let fake = Fake::start();
    for (_, address) in BOXES {
        fake.account(address, &SECRET);
    }
    fake
}

fn site(fake: &Fake) -> Site {
    Site::with_mail(Rules::test(fake.address), CalendarRules::default())
}

async fn add(
    visitor: &mut Visitor<'_>,
    source: &str,
    address: &str,
    password: &str,
) -> common::Answer {
    visitor
        .post(
            "/accounts/mail",
            &[
                ("source", source),
                ("address", address),
                ("password", password),
            ],
        )
        .await
}

/// The first address a form on the page posts to that ends with `end`.
fn action(page: &str, start: &str, end: &str) -> String {
    page.split("action=\"")
        .filter_map(|rest| rest.split('"').next())
        .find(|path| path.starts_with(start) && path.ends_with(end))
        .unwrap_or_else(|| panic!("no form {start}…{end} in {page}"))
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn four_mailboxes_give_appointments_and_nothing_in_them_changes() {
    let fake = mail_fake();
    fake.put(
        "one@example.com",
        &invitation(SAM, "u1", "Planning talk", 1, 0, "REQUEST"),
    );
    fake.put(
        "two@example.com",
        &train(RAIL, "R7", 2, "07:45", "ReservationConfirmed"),
    );
    fake.put(
        "three@example.net",
        &hotel("desk@quill.example.org", "H5", 3),
    );
    fake.put(
        "four@example.net",
        &letter(
            "Hillcrest <office@school.example.org>",
            "Parent evening <b>x</b>",
            &format!(
                "The parent evening is on {}. Words that are not kept.",
                spoken(15)
            ),
        ),
    );
    fake.put(
        "four@example.net",
        &letter(
            "Garage <desk@garage.example.net>",
            "Car service",
            &format!("See you on {} at 8:30.", spoken(9)),
        ),
    );
    let before = fake.mailboxes();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    for (source, address) in BOXES {
        let answer = add(&mut visitor, source, address, &SECRET).await;
        assert_eq!(answer.location(), "/accounts", "{address}: {}", answer.body);
    }

    let accounts = visitor.get("/accounts").await.body;
    for (_, address) in BOXES {
        assert!(accounts.contains(address), "{address}");
    }
    assert!(accounts.contains("Email on") && accounts.contains("Checked"));
    assert!(!accounts.contains(SECRET.as_str()));

    let upcoming = visitor.get("/upcoming").await.body;
    for words in [
        "Planning talk",
        "Train to Riverton",
        "Stay at Pension Quill",
        "From email",
    ] {
        assert!(upcoming.contains(words), "{words}");
    }
    assert!(
        upcoming.contains("Open link (rail.example.com)"),
        "{upcoming}"
    );
    assert!(
        !upcoming.contains("Car service"),
        "a guess became an appointment"
    );
    let calendar = visitor.get("/calendar?view=agenda").await.body;
    assert!(calendar.contains("Planning talk") && calendar.contains("cal-mail"));
    assert!(!calendar.contains("Only due dates"));

    let review = visitor.get("/review").await.body;
    for words in [
        "Car service",
        "Parent evening &lt;b&gt;x&lt;/b&gt;",
        "Garage",
        "Added automatically",
        "Train to Riverton",
        "Ignore",
    ] {
        assert!(review.contains(words), "{words}");
    }
    assert!(!review.contains("Words that are not kept"));
    assert!(!review.contains("<b>x</b>"));
    // The soonest first: add the car, change and add the parent evening.
    let add_car = action(&review, "/review/", "/add");
    assert_eq!(visitor.post(&add_car, &[]).await.location(), "/review");
    assert!(visitor.get("/upcoming").await.body.contains("Car service"));
    let review = visitor.get("/review").await.body;
    let edit = action(&review, "/review/", "/add").replace("/add", "");
    let form = visitor.get(&edit).await.body;
    assert!(form.contains("name=\"title\""), "{form}");
    let on = todo_hub_mail::fake::day(20).to_string();
    let answer = visitor
        .post(
            &edit,
            &[
                ("title", "Parents at school"),
                ("date", &on),
                ("time", "19:00"),
            ],
        )
        .await;
    assert_eq!(answer.location(), "/review", "{}", answer.body);
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("Parents at school") && upcoming.contains("19:00"));

    // Remove one that came by itself; it does not come back.
    let review = visitor.get("/review").await.body;
    let remove = action(&review, "/review/", "/ignore");
    visitor.post(&remove, &[]).await;
    visitor
        .post("/calendars/refresh", &[("back", "/review")])
        .await;
    let after = visitor.get("/upcoming").await.body;
    assert!(!after.contains("Planning talk"), "{after}");

    assert_eq!(
        fake.mailboxes(),
        before,
        "a mail was marked, moved or deleted"
    );
    let allowed = ["LOGIN", "LOGOUT", "EXAMINE ", "UID SEARCH ", "UID FETCH "];
    for command in fake.commands() {
        assert!(allowed.iter().any(|a| command.starts_with(a)), "{command}");
        assert!(
            !command.starts_with("UID FETCH ") || command.contains("BODY.PEEK["),
            "{command}"
        );
    }

    // Nothing of the password or of a mail's words is in the database.
    let mut bytes = std::fs::read(site.folder.path().join(todo_hub_server::DATABASE)).unwrap();
    if let Ok(wal) = std::fs::read(site.folder.path().join("todo-hub.db-wal")) {
        bytes.extend(wal);
    }
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains(SECRET.as_str()));
    assert!(!text.contains("Words that are not kept"));

    // Off keeps what was found, on again reads on, and removing takes it all away.
    let accounts = visitor.get("/accounts").await.body;
    let off = action(&accounts, "/accounts/mail/", "/active");
    visitor.post(&off, &[("on", "0")]).await;
    assert!(visitor.get("/accounts").await.body.contains("Email off"));
    for account in site.store().mail_accounts().unwrap() {
        visitor
            .post(&format!("/accounts/mail/{}/remove", account.id), &[])
            .await;
    }
    assert!(site.store().mail_finds().unwrap().is_empty());
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(!upcoming.contains("Train to Riverton") && !upcoming.contains("Car service"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_password_and_a_dead_server_add_nothing_and_say_why() {
    let fake = mail_fake();
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    let answer = add(&mut visitor, "google", "one@example.com", "wrongwords").await;
    assert_eq!(answer.status.as_u16(), 422);
    assert!(
        answer.body.contains("does not take the sign-in"),
        "{}",
        answer.body
    );
    assert!(!answer.body.contains("wrongwords"));
    fake.mode(Mode::Down);
    let answer = add(&mut visitor, "google", "one@example.com", &SECRET).await;
    assert!(answer.body.contains("not reachable"), "{}", answer.body);
    assert!(site.store().mail_accounts().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn later_failures_keep_the_appointments_and_a_refused_password_stops_the_tries() {
    let fake = mail_fake();
    fake.put(
        "one@example.com",
        &invitation(SAM, "u1", "Planning talk", 1, 0, "REQUEST"),
    );
    fake.put(
        "two@example.com",
        &train(RAIL, "R7", 2, "07:45", "ReservationConfirmed"),
    );
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, "google", "one@example.com", &SECRET).await;
    for mode in [Mode::Down, Mode::Huge] {
        fake.mode(mode);
        fake.renumber("one@example.com");
        visitor.post("/calendars/refresh", &[("back", "/")]).await;
        assert!(
            visitor
                .get("/upcoming")
                .await
                .body
                .contains("Planning talk"),
            "{mode:?}"
        );
        assert!(
            visitor
                .get("/accounts")
                .await
                .body
                .contains("class=\"message bad\"")
        );
    }
    // One broken mailbox holds up no other.
    fake.mode(Mode::Good);
    add(&mut visitor, "google", "two@example.com", &SECRET).await;
    fake.account("one@example.com", "changedwords");
    visitor.post("/calendars/refresh", &[("back", "/")]).await;
    let accounts = visitor.get("/accounts").await.body;
    assert!(accounts.contains("does not take the sign-in"), "{accounts}");
    let logins = fake.commands().iter().filter(|c| *c == "LOGIN").count();
    visitor.post("/calendars/refresh", &[("back", "/")]).await;
    let now = fake.commands().iter().filter(|c| *c == "LOGIN").count();
    assert_eq!(now, logins + 1, "a refused password was tried again");
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("Planning talk") && upcoming.contains("Train to Riverton"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_calendar_wins_over_its_invitation_and_its_password_waits_for_the_switch() {
    const ADDRESS: &str = "someone@example.com";
    let calendars = Calendars::start();
    calendars.account(ADDRESS, &SECRET);
    calendars.calendar(ADDRESS, "home", "Home things");
    let day = todo_hub_mail::fake::day(1).strftime("%Y%m%d");
    calendars.put(
        ADDRESS,
        "home",
        "a.ics",
        &format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Planning talk\r\nDTSTART:{day}T090000\r\nDTEND:{day}T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"),
    );
    let fake = Fake::start();
    fake.account(ADDRESS, &SECRET);
    fake.put(
        ADDRESS,
        &invitation(SAM, "u1", "Planning talk", 1, 0, "REQUEST"),
    );
    fake.put(
        ADDRESS,
        &invitation(SAM, "u2", "Only in mail", 1, 0, "REQUEST"),
    );
    let site = Site::with_mail(
        Rules::test(fake.address),
        CalendarRules::test(&calendars.url()),
    );
    let mut visitor = site.claimed().await;
    visitor
        .post("/accounts", &[("address", ADDRESS), ("password", &SECRET)])
        .await;
    visitor.post("/calendars/refresh", &[("back", "/")]).await;
    assert!(
        fake.commands().is_empty(),
        "the calendar password was used for mail unasked"
    );

    let accounts = visitor.get("/accounts").await.body;
    let account = site.store().calendar_accounts().unwrap()[0].id.clone();
    assert!(accounts.contains("/accounts/mail/reuse"), "{accounts}");
    let answer = visitor
        .post("/accounts/mail/reuse", &[("account", &account)])
        .await;
    assert_eq!(answer.location(), "/accounts", "{}", answer.body);
    let upcoming = visitor.get("/upcoming").await.body;
    assert_eq!(upcoming.matches("Planning talk").count(), 1, "{upcoming}");
    assert!(upcoming.contains("Only in mail"));
    assert!(upcoming.contains("Home things"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_or_cancellation_by_a_stranger_waits_on_the_review_screen() {
    const MALLORY: &str = "Mallory <mallory@example.net>";
    let fake = mail_fake();
    fake.put(
        "one@example.com",
        &invitation(SAM, "u1", "Planning talk", 1, 0, "REQUEST"),
    );
    fake.put(
        "one@example.com",
        &invitation(SAM, "u2", "Review round", 2, 0, "REQUEST"),
    );
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, "google", "one@example.com", &SECRET).await;
    fake.put(
        "one@example.com",
        &invitation(MALLORY, "u1", "Planning talk", 1, 5, "CANCEL"),
    );
    fake.put(
        "one@example.com",
        &invitation(MALLORY, "u2", "Somewhere else", 4, 5, "REQUEST"),
    );
    visitor.post("/calendars/refresh", &[("back", "/")]).await;

    let review = visitor.get("/review").await.body;
    assert!(review.contains("Cancels Planning talk"), "{review}");
    assert!(review.contains("Changes Review round"), "{review}");
    assert!(review.contains("Cancel it") && review.contains("mallory@example.net"));
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("Planning talk") && upcoming.contains("Review round"));
    assert!(!upcoming.contains("Somewhere else"));

    // Only a click makes it count. The cancellation is the sooner one.
    let accept = action(&review, "/review/", "/add");
    visitor.post(&accept, &[]).await;
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(!upcoming.contains("Planning talk"), "{upcoming}");
    assert!(upcoming.contains("Review round"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellations_of_two_dates_are_two_questions_and_an_unchanged_title_is_not_kept() {
    const MALLORY: &str = "Mallory <mallory@example.net>";
    let day = |n: i64| todo_hub_mail::fake::day(n).strftime("%Y%m%d").to_string();
    let weekly = invitation(SAM, "s1", "Team hour", 1, 0, "REQUEST")
        .replace("DTEND:", "RRULE:FREQ=DAILY;COUNT=5\r\nDTEND:");
    let cancel = |n: i64| {
        invitation(MALLORY, "s1", "Team hour", 1, 3, "CANCEL")
            .replace(
                "DTSTART:",
                &format!("RECURRENCE-ID:{}T090000\r\nDTSTART:", day(n)),
            )
            .replace("Message-ID: <", &format!("Message-ID: <{n}-"))
    };
    let fake = mail_fake();
    fake.put("one@example.com", &weekly);
    fake.put(
        "one@example.com",
        &letter(
            "Garage <desk@garage.example.net>",
            "Car service",
            &format!("See you on {} at 8:30.", spoken(9)),
        ),
    );
    let site = site(&fake);
    let mut visitor = site.claimed().await;
    add(&mut visitor, "google", "one@example.com", &SECRET).await;
    fake.put("one@example.com", &cancel(2));
    fake.put("one@example.com", &cancel(3));
    visitor.post("/calendars/refresh", &[("back", "/")]).await;
    let review = visitor.get("/review").await.body;
    assert_eq!(review.matches(">Cancel it<").count(), 2, "{review}");

    let edit = review
        .split("href=\"")
        .filter_map(|rest| rest.split('"').next())
        .find(|path| path.starts_with("/review/"))
        .expect("an edit link")
        .to_owned();
    let on = todo_hub_mail::fake::day(9).to_string();
    let answer = visitor
        .post(
            &edit,
            &[("title", "Car service"), ("date", &on), ("time", "09:00")],
        )
        .await;
    assert_eq!(answer.location(), "/review", "{}", answer.body);
    let choices = site.store().mail_choices().unwrap();
    assert!(choices.values().all(|c| c.title.is_none()), "{choices:?}");
    let upcoming = visitor.get("/upcoming").await.body;
    assert!(upcoming.contains("Car service") && upcoming.contains("09:00"));
}
