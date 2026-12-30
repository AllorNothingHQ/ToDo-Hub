//! What a mail gives, and which later mail may change it. All data is invented.

use std::collections::{BTreeMap, HashMap};

use todo_hub_mail::fake::{day, hotel, invitation, letter, spoken, train};
use todo_hub_mail::{
    Choice, Find, Kind, PER_MAILBOX, PER_SENDER, State, merge, read, review, shown,
};

const SAM: &str = "Sam Example <sam@example.org>";
const MALLORY: &str = "Mallory <mallory@example.net>";
const RAIL: &str = "Invented Rail <tickets@rail.example.com>";
const BOX: &str = "google:someone@example.com";

#[derive(Default)]
struct Mailbox {
    finds: BTreeMap<String, Find>,
    choices: HashMap<String, Choice>,
}

impl Mailbox {
    fn take(&mut self, raw: &str) {
        for find in read(raw.as_bytes(), jiff::Timestamp::now().as_millisecond()) {
            let changes = merge(BOX, &self.finds, find, &self.choices, day(0));
            self.finds.extend(changes);
        }
    }

    /// The title and first day of what shows.
    fn shows(&self) -> Vec<(String, String)> {
        let mut all: Vec<_> = shown(&self.finds, &self.choices)
            .into_iter()
            .map(|s| {
                let instance = s
                    .record
                    .main
                    .clone()
                    .or_else(|| s.record.changes.iter().find_map(|c| c.to.clone()))
                    .unwrap();
                let start = serde_json::to_string(&instance.start).unwrap();
                (instance.title, start)
            })
            .collect();
        all.sort();
        all
    }

    fn titles(&self) -> Vec<String> {
        self.shows().into_iter().map(|s| s.0).collect()
    }

    fn waiting(&self) -> Vec<(String, Find)> {
        review(&self.finds, &self.choices)
            .into_iter()
            .map(|(id, f)| (id.clone(), f.clone()))
            .collect()
    }

    fn add(&mut self, id: &str) {
        self.choices.entry(id.to_owned()).or_default().added = true;
    }

    fn ignore(&mut self, id: &str) {
        self.choices.entry(id.to_owned()).or_default().ignored = true;
    }
}

#[test]
fn an_invitation_is_added_updated_and_cancelled_by_its_sender() {
    let mut mail = Mailbox::default();
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    assert_eq!(mail.titles(), ["Planning"]);
    let before = mail.shows();
    mail.take(&invitation(SAM, "u1", "Planning moved", 4, 1, "REQUEST"));
    assert_eq!(mail.titles(), ["Planning moved"]);
    assert_ne!(mail.shows()[0].1, before[0].1);
    // An older version does not come back over a newer one.
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    assert_eq!(mail.titles(), ["Planning moved"]);
    mail.take(&invitation(SAM, "u1", "Planning moved", 4, 2, "CANCEL"));
    assert!(mail.shows().is_empty());
    assert!(mail.waiting().is_empty());
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    assert!(mail.shows().is_empty(), "a resent old mail revived it");
}

#[test]
fn a_stranger_cannot_change_or_cancel_and_only_the_person_can_allow_it() {
    let mut mail = Mailbox::default();
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    mail.take(&invitation(
        MALLORY,
        "u1",
        "Planning at my place",
        5,
        9,
        "REQUEST",
    ));
    mail.take(&invitation(MALLORY, "u1", "Planning", 3, 9, "CANCEL"));
    assert_eq!(mail.titles(), ["Planning"]);
    let waiting = mail.waiting();
    assert_eq!(waiting.len(), 2);
    assert!(
        waiting
            .iter()
            .all(|(_, f)| f.sender == "mallory@example.net")
    );

    // The same sender with another organizer is not enough either.
    let forged = invitation(SAM, "u1", "Other", 5, 9, "REQUEST")
        .replace("mailto:sam@example.org", "mailto:mallory@example.net");
    mail.take(&forged);
    assert_eq!(mail.titles(), ["Planning"]);

    let (cancel, _) = waiting.iter().find(|(_, f)| f.cancels).unwrap().clone();
    mail.add(&cancel);
    assert!(mail.shows().is_empty());
}

#[test]
fn an_accepted_change_replaces_the_appointment_and_an_ignored_one_stays_away() {
    let mut mail = Mailbox::default();
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    let change = invitation(MALLORY, "u1", "Planning later", 5, 1, "REQUEST");
    mail.take(&change);
    let (id, _) = mail.waiting().remove(0);
    mail.ignore(&id);
    mail.take(&change);
    assert!(mail.waiting().is_empty());
    mail.choices.clear();
    mail.add(&id);
    assert_eq!(mail.titles(), ["Planning later"]);
}

#[test]
fn guests_answers_and_counter_proposals_are_no_appointments() {
    let mut mail = Mailbox::default();
    for method in ["REPLY", "COUNTER", "REFRESH"] {
        mail.take(&invitation(SAM, "u2", "Answer", 3, 0, method));
    }
    assert!(mail.finds.is_empty());
}

#[test]
fn booking_data_gives_appointments_and_follows_its_provider() {
    let mut mail = Mailbox::default();
    mail.take(&train(RAIL, "R7", 3, "07:45", "ReservationConfirmed"));
    mail.take(&hotel("desk@quill.example.org", "H5", 6));
    assert_eq!(
        mail.titles(),
        ["Stay at Pension Quill", "Train to Riverton"]
    );
    let train_record = shown(&mail.finds, &mail.choices);
    let links: Vec<_> = train_record
        .iter()
        .map(|s| s.record.main.as_ref().unwrap().link.clone())
        .collect();
    // Only web links are kept.
    assert!(links.contains(&Some("https://rail.example.com/b/R7".into())));
    assert!(links.contains(&None));

    let before = mail.shows();
    mail.take(&train(MALLORY, "R7", 3, "09:45", "ReservationConfirmed"));
    mail.take(&train(MALLORY, "R7", 3, "07:45", "ReservationCancelled"));
    assert_eq!(mail.shows(), before);
    assert_eq!(mail.waiting().len(), 2);

    std::thread::sleep(std::time::Duration::from_millis(1100));
    mail.take(&train(RAIL, "R7", 3, "08:15", "ReservationConfirmed"));
    assert!(
        mail.shows().iter().any(|s| s.1.contains("08:15")),
        "{:?}",
        mail.shows()
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    mail.take(&train(RAIL, "R7", 3, "08:15", "ReservationCancelled"));
    assert_eq!(mail.titles(), ["Stay at Pension Quill"]);
}

#[test]
fn a_date_in_ordinary_text_waits_for_the_person() {
    let mut mail = Mailbox::default();
    let body = format!("We look forward to seeing you on {} at 8:30.", spoken(9));
    let mail_text = letter("Garage <desk@garage.example.net>", "Re: Car service", &body);
    mail.take(&mail_text);
    assert!(mail.shows().is_empty());
    let waiting = mail.waiting();
    assert_eq!(waiting.len(), 1);
    let (id, find) = &waiting[0];
    assert_eq!(find.kind, Kind::Text);
    assert_eq!(find.state, State::Review);
    let instance = find.instance().unwrap();
    assert_eq!(instance.title, "Car service");
    let start = serde_json::to_string(&instance.start).unwrap();
    assert!(start.contains(&format!("{}T08:30", day(9))), "{start}");
    // Nothing of the mail's words is kept.
    let kept = serde_json::to_string(find).unwrap();
    assert!(!kept.contains("look forward"), "{kept}");

    mail.ignore(id);
    mail.take(&mail_text.replace("Re: Car service", "Car service"));
    assert!(mail.waiting().is_empty(), "an ignored find came back");

    let mut other = Mailbox::default();
    for body in [
        "The price was 8.30 in version 3.".to_owned(),
        format!("Seen on {}.", spoken(-9)),
        format!("> Dinner on {} at 19:00", spoken(4)),
    ] {
        other.take(&letter("a@example.org", "News", &body));
    }
    let newsletter = letter(
        "shop@example.org",
        "Sale",
        &format!("Our sale event ends {}.", spoken(5)),
    )
    .replace(
        "MIME-Version",
        "List-Unsubscribe: <mailto:x@example.org>\r\nMIME-Version",
    );
    other.take(&newsletter);
    assert!(other.finds.is_empty(), "{:?}", other.finds);
}

#[test]
fn one_sender_cannot_fill_the_calendar() {
    let mut mail = Mailbox::default();
    for number in 0..PER_SENDER + 30 {
        mail.take(&invitation(
            MALLORY,
            &format!("s{number}"),
            "Win big",
            3,
            0,
            "REQUEST",
        ));
    }
    assert_eq!(mail.shows().len() + mail.waiting().len(), PER_SENDER + 10);
    mail.take(&invitation(SAM, "ok", "Planning", 3, 0, "REQUEST"));
    assert!(mail.titles().contains(&"Planning".to_owned()));
}

#[test]
fn many_invented_senders_cannot_fill_the_calendar_either() {
    let mut mail = Mailbox::default();
    for number in 0..PER_MAILBOX + 30 {
        mail.take(&invitation(
            &format!("s{number}@example.net"),
            &format!("m{number}"),
            "Win big",
            3,
            0,
            "REQUEST",
        ));
    }
    assert_eq!(mail.shows().len(), PER_MAILBOX);
    assert_eq!(mail.waiting().len(), 30);
}

#[test]
fn a_link_that_hides_its_host_is_not_offered() {
    let tricked = "https://evil.example\\@good.example/";
    assert_eq!(todo_hub_calendars::safe_link(tricked), None);
}

#[test]
fn broken_and_hostile_mails_break_nothing() {
    let now = jiff::Timestamp::now().as_millisecond();
    let calendar =
        |body: &str| format!("From: a@example.org\r\nContent-Type: text/calendar\r\n\r\n{body}");
    let html = |body: &str| format!("From: a@example.org\r\nContent-Type: text/html\r\n\r\n{body}");
    let nested = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n".repeat(2000);
    let odd = [
        String::new(),
        "not a mail".to_owned(),
        "Content-Type: text/plain; charset=x-nothing\r\nContent-Transfer-Encoding: base64\r\n\r\n!!!!".to_owned(),
        "Subject: =?utf-8?b?////?=\r\n\r\n\u{0}\u{1}".to_owned(),
        calendar("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART:99999999\r\nEND:VEVENT"),
        calendar(&"BEGIN:VEVENT\r\n".repeat(50_000)),
        calendar(&format!(
            "BEGIN:VCALENDAR\r\n{}END:VCALENDAR",
            "BEGIN:VEVENT\r\nUID:r\r\nDTSTART:20300101T000000\r\nRRULE:FREQ=SECONDLY\r\nEND:VEVENT\r\n".repeat(3000)
        )),
        html(&"<div>".repeat(100_000)),
        html(&format!("<p {}>", (0..30_000).map(|i| format!("a{i}=1 ")).collect::<String>())),
        html(&format!("<script type=\"application/ld+json\">{}</script>", "[".repeat(100_000))),
        html(&format!(
            "<script type=\"application/ld+json\">[{}{{}}]</script>",
            "{\"@type\":\"TrainReservation\"},".repeat(3000)
        )),
        html(&"<div itemscope itemprop=a>".repeat(5000)),
        nested,
    ];
    let started = std::time::Instant::now();
    for raw in &odd {
        assert!(
            read(raw.as_bytes(), now).len() <= 12,
            "{}",
            &raw[..raw.len().min(60)]
        );
    }
    // Bytes that are no text at all.
    let noise: Vec<u8> = (0..100_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let _ = read(&noise, now);
    assert!(started.elapsed().as_secs() < 60);
}

#[test]
fn two_senders_in_one_mail_are_not_trusted() {
    let mut mail = Mailbox::default();
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    let both = invitation(SAM, "u1", "Planning", 3, 5, "CANCEL").replace(
        "From: Sam Example <sam@example.org>",
        "From: sam@example.org, mallory@example.net",
    );
    mail.take(&both);
    assert_eq!(mail.titles(), ["Planning"]);
}

/// An invitation that began yesterday and goes on every day.
fn endless(from: &str, uid: &str) -> String {
    let start = day(-1).strftime("%Y%m%d").to_string();
    let coming = day(3).strftime("%Y%m%d").to_string();
    invitation(from, uid, "Win big", 3, 0, "REQUEST").replace(
        &format!("DTSTART:{coming}T090000"),
        &format!("RRULE:FREQ=DAILY\r\nDTSTART:{start}T090000"),
    )
}

#[test]
fn a_series_that_began_in_the_past_counts_against_the_limit() {
    let mut mail = Mailbox::default();
    for number in 0..PER_SENDER + 5 {
        let text = endless(MALLORY, &format!("e{number}"));
        assert!(text.contains("RRULE"), "{text}");
        mail.take(&text);
    }
    assert_eq!(mail.shows().len(), PER_SENDER);
}

#[test]
fn moving_past_invitations_into_the_future_does_not_pass_the_limit() {
    let mut mail = Mailbox::default();
    for number in 0..PER_SENDER + 5 {
        mail.take(&invitation(
            MALLORY,
            &format!("p{number}"),
            "Old",
            -3,
            0,
            "REQUEST",
        ));
    }
    for number in 0..PER_SENDER + 5 {
        mail.take(&invitation(
            MALLORY,
            &format!("p{number}"),
            "New",
            3,
            1,
            "REQUEST",
        ));
    }
    let coming = mail.titles().iter().filter(|t| *t == "New").count();
    assert_eq!(coming, PER_SENDER);
}

#[test]
fn tomorrow_is_counted_from_the_senders_own_day() {
    // Sent late in the evening, far west of Greenwich.
    let sent = day(0).strftime("%d %b %Y").to_string();
    let mail = letter("a@example.org", "Dinner", "Dinner tomorrow at 19:00.");
    let start = mail.find("Date: ").expect("a date") + 6;
    let end = start + mail[start..].find("\r\n").unwrap();
    let mail = format!("{}{sent} 23:30:00 -1100{}", &mail[..start], &mail[end..]);
    let now = jiff::Timestamp::now().as_millisecond() + 2 * 86_400_000;
    let found = read(mail.as_bytes(), now);
    assert_eq!(found.len(), 1, "{found:?}");
    let start = format!("{:?}", found[0].instance().unwrap().start);
    assert!(start.contains(&day(1).to_string()), "{start}");
}

#[test]
fn finds_already_decided_leave_room_for_new_ones() {
    let mut mail = Mailbox::default();
    for number in 0..10 {
        mail.take(&letter(
            "a@example.org",
            &format!("Visit {number}"),
            &format!("The meeting is on {}.", spoken(number + 2)),
        ));
    }
    assert_eq!(mail.waiting().len(), 10);
    for (id, _) in mail.waiting() {
        mail.ignore(&id);
    }
    mail.take(&letter(
        "a@example.org",
        "One more",
        &format!("The meeting is on {}.", spoken(20)),
    ));
    assert_eq!(mail.waiting().len(), 1);
}

#[test]
fn a_newer_version_from_the_sender_wins_over_an_accepted_change() {
    let mut mail = Mailbox::default();
    mail.take(&invitation(SAM, "u1", "Planning", 3, 0, "REQUEST"));
    mail.take(&invitation(MALLORY, "u1", "Elsewhere", 4, 1, "REQUEST"));
    let id = mail.waiting()[0].0.clone();
    mail.add(&id);
    assert_eq!(mail.titles(), ["Elsewhere"]);
    mail.take(&invitation(
        SAM,
        "u1",
        "Planning after all",
        5,
        2,
        "REQUEST",
    ));
    assert_eq!(mail.titles(), ["Planning after all"]);
}
