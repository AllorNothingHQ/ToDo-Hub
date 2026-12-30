//! Appointments land on the right day. All data here is invented.

use jiff::civil::{Date, Time, date, time};
use jiff::tz::TimeZone;
use todo_hub_calendars::{Occurrence, occurrences, parse};

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

fn ics(body: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}END:VCALENDAR\r\n",
        body.replace('\n', "\r\n")
    )
}

fn event(lines: &str) -> String {
    format!("BEGIN:VEVENT\nUID:one\n{lines}\nEND:VEVENT\n")
}

fn seen(body: &str, from: Date, to: Date, in_zone: &str) -> Vec<Occurrence> {
    let record = parse(&ics(body)).expect("an appointment");
    occurrences(&record, from, to, &zone(in_zone))
}

/// (first day, last day, start time) of each.
fn days(found: &[Occurrence]) -> Vec<(Date, Date, Option<Time>)> {
    found.iter().map(|o| (o.first, o.last, o.start)).collect()
}

fn january(found: &[Occurrence]) -> Vec<i8> {
    found.iter().map(|o| o.first.day()).collect()
}

fn month(body: &str) -> Vec<Occurrence> {
    seen(body, date(2027, 1, 1), date(2027, 1, 31), "Europe/Berlin")
}

#[test]
fn all_day_ends_before_dtend() {
    let found = month(&event(
        "SUMMARY:Trip\nDTSTART;VALUE=DATE:20270105\nDTEND;VALUE=DATE:20270108",
    ));
    assert_eq!(days(&found), [(date(2027, 1, 5), date(2027, 1, 7), None)]);
    assert_eq!(found[0].title, "Trip");
    let one = month(&event("DTSTART;VALUE=DATE:20270105"));
    assert_eq!(days(&one), [(date(2027, 1, 5), date(2027, 1, 5), None)]);
    let long = month(&event("DTSTART;VALUE=DATE:20270105\nDURATION:P1W"));
    assert_eq!(days(&long)[0].1, date(2027, 1, 11));
}

#[test]
fn an_all_day_stays_on_its_day_in_every_zone() {
    let body = event("DTSTART;VALUE=DATE:20270105\nDTEND;VALUE=DATE:20270106");
    for name in ["Pacific/Auckland", "America/Los_Angeles"] {
        let found = seen(&body, date(2027, 1, 1), date(2027, 1, 31), name);
        assert_eq!(days(&found), [(date(2027, 1, 5), date(2027, 1, 5), None)]);
    }
}

#[test]
fn other_time_zones_move_the_day() {
    // 23:00 in New York is 05:00 the next day in Berlin.
    let body = event(
        "DTSTART;TZID=America/New_York:20270105T230000\nDTEND;TZID=America/New_York:20270106T000000",
    );
    assert_eq!(
        days(&month(&body)),
        [(date(2027, 1, 6), date(2027, 1, 6), Some(time(5, 0, 0, 0)))]
    );
    let utc = month(&event("DTSTART:20270105T233000Z\nDURATION:PT30M"));
    assert_eq!(utc[0].first, date(2027, 1, 6));
    assert_eq!(utc[0].start, Some(time(0, 30, 0, 0)));
    assert_eq!(utc[0].end, Some(time(1, 0, 0, 0)));
}

#[test]
fn zone_names_of_other_programs_and_unknown_ones() {
    let windows = month(&event(
        "DTSTART;TZID=\"Eastern Standard Time\":20270105T230000",
    ));
    assert_eq!(windows[0].first, date(2027, 1, 6));
    let path = month(&event(
        "DTSTART;TZID=/example.org/2027/America/New_York:20270105T230000",
    ));
    assert_eq!(path[0].first, date(2027, 1, 6));
    let custom = format!(
        "BEGIN:VTIMEZONE\nTZID:Custom\nBEGIN:STANDARD\nDTSTART:19700101T000000\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0500\nEND:STANDARD\nEND:VTIMEZONE\n{}",
        event("DTSTART;TZID=Custom:20270105T230000")
    );
    assert_eq!(month(&custom)[0].first, date(2027, 1, 6));
    // Nothing known about it: the time as written.
    let unknown = month(&event("DTSTART;TZID=Nowhere:20270105T230000"));
    assert_eq!(unknown[0].start, Some(time(23, 0, 0, 0)));
}

#[test]
fn several_days_and_an_end_at_midnight() {
    let several = month(&event(
        "DTSTART;TZID=Europe/Berlin:20270105T180000\nDTEND;TZID=Europe/Berlin:20270107T090000",
    ));
    assert_eq!(
        (several[0].first, several[0].last),
        (date(2027, 1, 5), date(2027, 1, 7))
    );
    let midnight = month(&event(
        "DTSTART;TZID=Europe/Berlin:20270105T220000\nDTEND;TZID=Europe/Berlin:20270106T000000",
    ));
    assert_eq!(midnight[0].last, date(2027, 1, 5));
    // One that began before the window still shows.
    let running = seen(
        &event("DTSTART;VALUE=DATE:20261230\nDTEND;VALUE=DATE:20270103"),
        date(2027, 1, 1),
        date(2027, 1, 31),
        "Europe/Berlin",
    );
    assert_eq!(running.len(), 1);
}

#[test]
fn repeats_with_count_until_and_skipped_dates() {
    let count = month(&event(
        "DTSTART;VALUE=DATE:20270104\nRRULE:FREQ=WEEKLY;COUNT=3",
    ));
    assert_eq!(january(&count), [4, 11, 18]);
    let until = month(&event(
        "DTSTART;TZID=Europe/Berlin:20270104T100000\nRRULE:FREQ=DAILY;UNTIL=20270107T090000Z\nEXDATE;TZID=Europe/Berlin:20270105T100000",
    ));
    assert_eq!(january(&until), [4, 6, 7]);
    // An exception written in another zone is the same moment.
    let elsewhere = month(&event(
        "DTSTART;TZID=Europe/Berlin:20270104T100000\nRRULE:FREQ=DAILY;COUNT=3\nEXDATE:20270105T090000Z",
    ));
    assert_eq!(january(&elsewhere), [4, 6]);
    let extra = month(&event(
        "DTSTART;VALUE=DATE:20270104\nRDATE;VALUE=DATE:20270120,20270122",
    ));
    assert_eq!(january(&extra), [4, 20, 22]);
    let second = month(&event(
        "DTSTART;VALUE=DATE:20270112\nRRULE:FREQ=MONTHLY;BYDAY=2TU;COUNT=2",
    ));
    assert_eq!(january(&second), [12]);
}

#[test]
fn moved_and_cancelled_dates() {
    let series =
        "DTSTART;TZID=Europe/Berlin:20270104T100000\nRRULE:FREQ=WEEKLY;COUNT=4\nSUMMARY:Class";
    let moved = "RECURRENCE-ID;TZID=Europe/Berlin:20270111T100000\nDTSTART;TZID=Europe/Berlin:20270113T150000\nSUMMARY:Class moved";
    let gone = "RECURRENCE-ID:20270118T090000Z\nDTSTART;TZID=Europe/Berlin:20270118T100000\nSTATUS:CANCELLED";
    let body = event(series) + &event(moved) + &event(gone);
    let found = month(&body);
    assert_eq!(january(&found), [4, 13, 25]);
    assert_eq!(found[1].title, "Class moved");
    assert_eq!(found[1].start, Some(time(15, 0, 0, 0)));
    // Moved into a window its series does not reach.
    let into = seen(&body, date(2027, 1, 13), date(2027, 1, 13), "Europe/Berlin");
    assert_eq!(into.len(), 1);
    // Invited to one date of a series only.
    assert_eq!(month(&event(moved)).len(), 1);
    assert!(
        parse(&ics(&event(
            "DTSTART;VALUE=DATE:20270104\nSTATUS:CANCELLED"
        )))
        .is_none()
    );
}

#[test]
fn clock_changes_keep_the_wall_time() {
    // Europe goes to summer time on 28 March 2027, the United States on 14 March.
    let weekly = event("DTSTART;TZID=Europe/Berlin:20270321T090000\nRRULE:FREQ=WEEKLY;COUNT=2");
    let at_home = seen(
        &weekly,
        date(2027, 3, 1),
        date(2027, 4, 30),
        "Europe/Berlin",
    );
    assert!(at_home.iter().all(|o| o.start == Some(time(9, 0, 0, 0))));
    let abroad = seen(
        &weekly,
        date(2027, 3, 1),
        date(2027, 4, 30),
        "America/New_York",
    );
    let starts: Vec<_> = abroad.iter().filter_map(|o| o.start).collect();
    assert_eq!(starts, [time(4, 0, 0, 0), time(3, 0, 0, 0)]);
    // A time the clock skips moves on by the gap.
    let skipped = seen(
        &event("DTSTART;TZID=Europe/Berlin:20270327T023000\nRRULE:FREQ=DAILY;COUNT=2"),
        date(2027, 3, 1),
        date(2027, 4, 30),
        "Europe/Berlin",
    );
    assert_eq!(skipped[1].first, date(2027, 3, 28));
    assert_eq!(skipped[1].start, Some(time(3, 30, 0, 0)));
}

#[test]
fn repeats_are_bounded_and_old_series_still_show() {
    let old = month(&event("DTSTART;VALUE=DATE:19990101\nRRULE:FREQ=DAILY"));
    assert_eq!(old.len(), 31);
    for rule in [
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
        "FREQ=SECONDLY",
        "FREQ=MINUTELY",
        "FREQ=DAILY;INTERVAL=0",
        "nonsense",
    ] {
        let found = month(&event(&format!("DTSTART:19990101T000000Z\nRRULE:{rule}")));
        assert!(found.len() <= 1, "{rule}: {}", found.len());
    }
    let hourly = month(&event("DTSTART:20270101T000000Z\nRRULE:FREQ=HOURLY"));
    assert!(hourly.len() <= 1000);
}

#[test]
fn text_links_and_bad_input() {
    let found = month(&event(
        "SUMMARY:Lunch\\, then <b>walk</b>\\n\nLOCATION;LANGUAGE=en:Caf\n é\nURL:https://example.org/a\nDTSTART;VALUE=DATE:20270105",
    ));
    assert_eq!(found[0].title, "Lunch, then <b>walk</b>");
    assert_eq!(found[0].place, "Café");
    assert_eq!(found[0].link.as_deref(), Some("https://example.org/a"));
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://x y",
        "HTTPS://",
    ] {
        let found = month(&event(&format!("URL:{url}\nDTSTART;VALUE=DATE:20270105")));
        assert_eq!(found[0].link, None, "{url}");
    }
    for bad in [
        "",
        "not a calendar",
        "BEGIN:VEVENT\nDTSTART:garbage\nEND:VEVENT",
        "BEGIN:VEVENT\nDTSTART;VALUE=DATE:20271399\nEND:VEVENT",
        "BEGIN:VEVENT\nSUMMARY:no start\nEND:VEVENT",
        "DTSTART:é\n:::\n;;;=\"",
    ] {
        assert!(parse(bad).is_none(), "{bad}");
    }
    let long = month(&event(&format!(
        "SUMMARY:{}\nDTSTART;VALUE=DATE:20270105",
        "x".repeat(10_000)
    )));
    assert!(long[0].title.chars().count() <= 500);
    // A span of centuries is cut.
    let endless = month(&event(
        "DTSTART;VALUE=DATE:19000101\nDTEND;VALUE=DATE:99991231",
    ));
    assert!(endless.len() <= 1);
}

#[test]
fn odd_rules_and_records_from_elsewhere_stay_harmless() {
    for rule in [
        "FREQ=YEARLY;INTERVAL=65535",
        "FREQ=MONTHLY;BYSETPOS=-366;BYDAY=MO",
        "FREQ=YEARLY;BYWEEKNO=53;BYDAY=SU;BYSETPOS=400",
        "FREQ=WEEKLY;COUNT=4294967295;WKST=XX",
        "FREQ=HOURLY;BYHOUR=1;BYMINUTE=1;BYSECOND=1;INTERVAL=65535",
        "FREQ=DAILY;UNTIL=99999999T999999Z",
        "FREQ=DAILY;BYMONTHDAY=-31;BYYEARDAY=-366;BYEASTER=1",
    ] {
        for start in ["19000101T000000Z", "22001231T235959Z"] {
            let body = event(&format!("DTSTART:{start}\nRRULE:{rule}"));
            assert!(month(&body).len() <= 31 * 24, "{rule}");
        }
    }
    // What a connected server hands over was not read by this computer's parser.
    let mut record = parse(&ics(&event("DTSTART;VALUE=DATE:20270105"))).unwrap();
    let main = record.main.as_mut().unwrap();
    main.length = i64::MAX;
    main.link = Some("javascript:alert(1)".into());
    record.rules = vec!["FREQ=DAILY".into(); 1000];
    let found = occurrences(&record, date(2027, 1, 1), date(2027, 1, 31), &zone("UTC"));
    assert!(found.len() <= 31 && found.iter().all(|o| o.link.is_none()));
}

#[test]
fn a_rule_that_names_every_second_of_a_year_is_not_followed() {
    let all = |count: u32| {
        (0..count)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let rule = format!(
        "FREQ=YEARLY;BYDAY=MO,TU,WE,TH,FR,SA,SU;BYHOUR={};BYMINUTE={};BYSECOND={}",
        all(24),
        all(60),
        all(60)
    );
    let body = event(&format!("DTSTART:20270105T090000Z\nRRULE:{rule}"));
    // The first look at the time zones reads them from disk, which on a fresh machine can take
    // longer than the limit. That is not what is measured here.
    zone("Europe/Berlin");
    let started = std::time::Instant::now();
    assert!(month(&body).len() <= 1);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}
