//! What the widget lists, when a reminder is due, and where the widget's window goes.

use std::collections::HashSet;

use jiff::civil::{date, time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use todo_hub_core::agenda::groups;
use todo_hub_core::place::{Place, Rect, Screen, moved_to, place};
use todo_hub_core::remind::{Candidate, Kind, Settings, Summary, due, message, ready, summary_day};

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[test]
fn overdue_today_and_the_next_two_days() {
    let today = date(2026, 12, 31);
    let items = vec![
        (date(2027, 1, 3), None, "too far"),
        (date(2027, 1, 2), None, "second"),
        (date(2026, 12, 31), None, "untimed"),
        (date(2026, 12, 31), Some(time(18, 0, 0, 0)), "late"),
        (date(2026, 12, 31), Some(time(9, 0, 0, 0)), "early"),
        (date(2026, 12, 1), None, "old"),
        (date(2026, 12, 30), None, "yesterday"),
    ];
    let found = groups(today, items);
    assert_eq!(found.overdue, ["old", "yesterday"]);
    assert_eq!(found.days[0], (today, vec!["early", "late", "untimed"]));
    assert_eq!(found.days[1], (date(2027, 1, 1), vec![]));
    assert_eq!(found.days[2], (date(2027, 1, 2), vec!["second"]));
}

#[test]
fn midnight_moves_everything_along_in_the_readers_zone() {
    let here = zone("Europe/Berlin");
    let before = at("2026-03-28T22:59:00Z").to_zoned(here.clone()).date();
    let after = at("2026-03-28T23:00:00Z").to_zoned(here).date();
    assert_eq!((before, after), (date(2026, 3, 28), date(2026, 3, 29)));
    let item = vec![(before, None, "x")];
    assert!(groups(before, item.clone()).overdue.is_empty());
    assert_eq!(groups(after, item).overdue, ["x"]);
}

fn todo(key: &str, event: &str) -> Candidate {
    Candidate {
        key: key.to_owned(),
        kind: Kind::Todo,
        id: key.to_owned(),
        title: format!("title {key}"),
        event: at(event),
        before: SignedDuration::ZERO,
        set_at: None,
        day: date(2026, 1, 5),
        time: time(10, 0, 0, 0),
    }
}

fn keys(found: &[Candidate]) -> Vec<&str> {
    found.iter().map(|c| c.key.as_str()).collect()
}

const BASE: &str = "2026-01-01T00:00:00Z";

#[test]
fn a_reminder_is_due_once_from_its_time_on() {
    let items = vec![todo("a", "2026-01-05T10:00:00Z")];
    let mut sent = HashSet::new();
    assert!(due(at("2026-01-05T09:59:59Z"), at(BASE), &items, &sent).is_empty());
    let found = due(at("2026-01-05T10:00:00Z"), at(BASE), &items, &sent);
    assert_eq!(keys(&found), ["a"]);
    sent.insert("a".to_owned());
    // Two updates in a row, a restart and a clock set back.
    assert!(due(at("2026-01-05T10:00:00Z"), at(BASE), &items, &sent).is_empty());
    assert!(due(at("2026-01-05T09:00:00Z"), at(BASE), &items, &sent).is_empty());
}

#[test]
fn what_was_missed_comes_but_not_from_long_ago_or_before_the_first_start() {
    let items = vec![
        todo("asleep", "2026-01-05T02:00:00Z"),
        todo("also", "2026-01-05T06:00:00Z"),
        todo("long ago", "2026-01-03T06:00:00Z"),
        todo("before", "2025-12-31T23:00:00Z"),
    ];
    let now = at("2026-01-05T08:00:00Z");
    assert_eq!(
        keys(&due(now, at(BASE), &items, &HashSet::new())),
        ["asleep", "also"]
    );
    let first_start = at("2026-01-05T07:00:00Z");
    assert!(due(now, first_start, &items, &HashSet::new()).is_empty());
}

#[test]
fn a_time_that_had_passed_when_it_was_set_gives_no_reminder() {
    let mut late = todo("a", "2026-01-05T09:00:00Z");
    late.set_at = Some(at("2026-01-05T15:00:00Z"));
    let now = at("2026-01-05T15:00:01Z");
    assert!(due(now, at(BASE), &[late.clone()], &HashSet::new()).is_empty());
    // Set before its time, seen after it: from another computer, or during sleep.
    late.set_at = Some(at("2026-01-05T08:00:00Z"));
    assert_eq!(due(now, at(BASE), &[late], &HashSet::new()).len(), 1);
}

#[test]
fn an_appointment_is_announced_ahead_also_when_set_up_at_short_notice() {
    let mut soon = todo("a", "2026-01-05T10:00:00Z");
    soon.kind = Kind::Appointment;
    soon.before = SignedDuration::from_mins(15);
    soon.set_at = Some(at("2026-01-05T09:55:00Z"));
    let none = HashSet::new();
    assert!(due(at("2026-01-05T09:44:00Z"), at(BASE), &[soon.clone()], &none).is_empty());
    assert_eq!(
        due(at("2026-01-05T09:55:00Z"), at(BASE), &[soon], &none).len(),
        1
    );
}

#[test]
fn the_summary_comes_once_a_day_at_its_time_also_across_a_clock_change() {
    let here = zone("Europe/Berlin");
    let nine = time(9, 0, 0, 0);
    let none = HashSet::new();
    let day = |now: &str, sent: &HashSet<String>| {
        summary_day(&at(now).to_zoned(here.clone()), nine, at(BASE), sent)
    };
    assert_eq!(day("2026-03-28T07:59:00Z", &none), None);
    assert_eq!(day("2026-03-28T08:00:00Z", &none), Some(date(2026, 3, 28)));
    // The day after the clocks went forward, nine is an hour earlier.
    assert_eq!(day("2026-03-29T07:00:00Z", &none), Some(date(2026, 3, 29)));
    let sent = HashSet::from(["summary:2026-03-29".to_owned()]);
    assert_eq!(day("2026-03-29T12:00:00Z", &sent), None);
    // Not on the day of the first start when nine was before it.
    let first = at("2026-03-29T12:00:00Z");
    let now = at("2026-03-29T13:00:00Z").to_zoned(here);
    assert_eq!(summary_day(&now, nine, first, &none), None);
}

#[test]
fn one_reminder_is_named_and_several_come_as_one() {
    let settings = Settings::default();
    let one = message(&[todo("a", BASE)], None, &settings).unwrap();
    assert_eq!(one.title, "title a");
    assert_eq!(one.path, "/tasks/a");
    assert_eq!(one.done.as_deref(), Some("a"));

    let many: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .map(|k| todo(k, BASE))
        .collect();
    let combined = message(&many, None, &settings).unwrap();
    assert_eq!(combined.title, "6 reminders");
    assert!(combined.body.contains("title a") && combined.body.contains("and 2 more"));
    assert_eq!((combined.path.as_str(), combined.done), ("/", None));

    let summary = Summary {
        today: 2,
        overdue: 1,
    };
    let only = message(&[], Some(summary), &settings).unwrap();
    assert_eq!(only.body, "2 due today, 1 overdue");
    assert!(message(&[], Some(Summary::default()), &settings).is_none());
    assert!(message(&[], None, &settings).is_none());
}

#[test]
fn titles_can_be_kept_off_the_lock_screen() {
    let settings = Settings {
        hide_titles: true,
        ..Settings::default()
    };
    let one = message(&[todo("secret", BASE)], None, &settings).unwrap();
    assert_eq!(
        (one.title.as_str(), one.body.as_str()),
        ("1 to-do is due", "")
    );
    let mut visit = todo("secret", BASE);
    visit.kind = Kind::Appointment;
    let visit = message(&[visit], None, &settings).unwrap();
    assert_eq!(visit.title, "1 appointment soon");
    let two = message(&[todo("x", BASE), todo("y", BASE)], None, &settings).unwrap();
    assert_eq!((two.title.as_str(), two.body.as_str()), ("2 reminders", ""));
}

#[test]
fn defaults() {
    let settings = Settings::default();
    assert!(settings.todo && settings.appointment && settings.summary && !settings.hide_titles);
    assert_eq!((settings.todo_before, settings.appointment_before), (0, 15));
    assert_eq!(settings.summary_at, time(9, 0, 0, 0));
}

#[test]
fn after_a_start_or_sleep_it_waits_a_moment_for_the_server() {
    let woke = at("2026-01-05T08:00:00Z");
    let later = |seconds| woke + SignedDuration::from_secs(seconds);
    // Alone: a few seconds for the app's own reading.
    assert!(!ready(later(2), woke, false, None));
    assert!(ready(later(10), woke, false, None));
    // With a server: until a sync went through, but not forever.
    assert!(!ready(
        later(10),
        woke,
        true,
        Some(at("2026-01-05T07:00:00Z"))
    ));
    assert!(ready(later(10), woke, true, Some(later(5))));
    assert!(ready(later(31), woke, true, None));
}

fn screen(x: i32, y: i32, width: u32, height: u32, scale: f64) -> Screen {
    Screen {
        work: Rect {
            x,
            y,
            width,
            height,
        },
        scale,
    }
}

#[test]
fn the_window_returns_to_where_it_was() {
    let screens = [
        screen(0, 0, 1920, 1040, 1.0),
        screen(1920, 0, 2560, 1400, 1.5),
    ];
    let saved = Place {
        x: 2000,
        y: 100,
        width: 360.0,
        height: 500.0,
    };
    let found = place(Some(saved), &screens);
    assert_eq!(
        (found.x, found.y, found.width, found.height),
        (2000, 100, 540, 750)
    );
}

#[test]
fn a_screen_that_is_gone_or_smaller_brings_the_window_back_into_view() {
    let screens = [screen(0, 0, 1920, 1040, 1.0)];
    let gone = Place {
        x: 3000,
        y: 100,
        width: 340.0,
        height: 500.0,
    };
    let found = place(Some(gone), &screens);
    assert!(found.x >= 0 && found.x + found.width as i32 <= 1920);
    assert_eq!((found.width, found.height), (340, 500));
    let low = Place {
        x: 1800,
        y: 900,
        width: 340.0,
        height: 2000.0,
    };
    let found = place(Some(low), &screens);
    assert_eq!((found.x, found.y, found.height), (1580, 0, 1040));
    // First time: the top right corner.
    let first = place(None, &screens);
    assert_eq!((first.x, first.y), (1920 - 340 - 16, 16));
    assert_eq!(place(None, &[]).width, 340);
}

#[test]
fn where_the_program_put_the_window_does_not_replace_the_kept_place() {
    let at = |x| Place {
        x,
        y: 16,
        width: 340.0,
        height: 560.0,
    };
    // Its screen is gone: the window is put somewhere else. The kept place stays.
    let mut put = Some(at(1564));
    assert_eq!(moved_to(at(1564), &mut put), None);
    // The person moves it, also back to where it was put: both are kept.
    assert_eq!(moved_to(at(300), &mut put), Some(at(300)));
    assert_eq!(moved_to(at(1564), &mut put), Some(at(1564)));
}

#[test]
fn a_place_is_kept_as_text() {
    let saved = Place {
        x: -5,
        y: 7,
        width: 340.0,
        height: 560.5,
    };
    assert_eq!(Place::parse(&saved.code()), Some(saved));
    assert_eq!(Place::parse("nonsense"), None);
    assert_eq!(Place::parse("1,2,NaN,3"), None);
}
