//! The widget's page, its settings and the reminders, all of which only the Windows app has.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{FakeShell, Site, Visitor};
use jiff::civil::{date, time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan, Zoned};
use todo_hub_server::{Desktop, Link, LinkStatus, Notes, NotesStatus};
use todo_hub_store::{Store, TaskData};

const KEY: &str = "window key of this run";
const HERE: &str = "127.0.0.1:50000";

struct Alone;

impl Link for Alone {
    fn status(&self) -> LinkStatus {
        LinkStatus::default()
    }

    fn connect(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn disconnect(&self) -> Result<(), String> {
        Ok(())
    }
}

impl Notes for Alone {
    fn status(&self) -> NotesStatus {
        NotesStatus::default()
    }

    fn choose_folder(&self) -> Result<(), String> {
        Ok(())
    }

    fn save(&self, _: &str, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        Ok(())
    }
}

fn app_site() -> (Site, Arc<FakeShell>) {
    let shell = Arc::new(FakeShell::default());
    let site = Site::open(Some(Desktop {
        key: KEY.to_owned(),
        link: Arc::new(Alone),
        notes: Arc::new(Alone),
        browser: Box::new(|_| {}),
        shell: shell.clone(),
    }));
    (site, shell)
}

fn window(site: &Site) -> Visitor<'_> {
    let mut visitor = site.visitor();
    visitor.peer = HERE;
    visitor.cookie = format!("todohub_window={KEY}");
    visitor
}

/// The app's window, after the password was chosen.
async fn signed_in(site: &Site) -> Visitor<'_> {
    let mut visitor = window(site);
    let code = site.code();
    let fields = [
        ("code", code.as_str()),
        ("password", common::PASSWORD),
        ("repeat", common::PASSWORD),
    ];
    visitor.post("/setup", &fields).await;
    visitor.cookie = format!("todohub_window={KEY}");
    visitor
}

fn utc(store: &Store) {
    store.set_setting("timezone", "UTC").unwrap();
}

fn now() -> Zoned {
    Timestamp::now().to_zoned(TimeZone::UTC)
}

fn todo(store: &Store, title: &str, when: Option<Zoned>, day_only: bool) -> String {
    store
        .add_task(&TaskData {
            title: title.into(),
            due_date: when.as_ref().map(Zoned::date),
            due_time: when.filter(|_| !day_only).map(|w| w.time()),
            ..TaskData::default()
        })
        .unwrap()
}

fn later(minutes: i64) -> Zoned {
    now().checked_add(minutes.minutes()).unwrap()
}

#[tokio::test]
async fn the_widget_lists_overdue_today_and_two_more_days_as_text() {
    let (site, _) = app_site();
    let mut window = signed_in(&site).await;
    let store = site.store();
    utc(&store);
    let day = |days: i64| Some(now().checked_add(days.days()).unwrap());
    todo(&store, "<b>late one</b>", day(-3), true);
    todo(&store, "today one", day(0), true);
    todo(&store, "second one", day(2), true);
    todo(&store, "far one", day(3), true);
    todo(&store, "no date", None, true);
    let page = window.get("/widget").await;
    assert_eq!(page.status, StatusCode::OK);
    for shown in [
        "&lt;b&gt;late one",
        "today one",
        "second one",
        "Nothing due",
    ] {
        assert!(page.body.contains(shown), "{shown}");
    }
    assert!(!page.body.contains("<b>late one"));
    assert!(!page.body.contains("far one") && !page.body.contains("no date"));
}

#[tokio::test]
async fn the_widget_shows_no_setup_and_opens_no_way_in() {
    let (site, shell) = app_site();
    let mut window = window(&site);
    // Not claimed: no list and no code, only the way to the main window.
    let page = window.get("/widget").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains(&site.code()) && !page.body.contains("password\" name"));
    let mut stranger = site.visitor();
    stranger.peer = HERE;
    for path in ["/widget", "/widget/open"] {
        assert_eq!(stranger.get(path).await.status, StatusCode::FORBIDDEN);
    }
    assert!(shell.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_server_has_no_widget_and_never_reminds() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    assert_eq!(visitor.get("/widget").await.status, StatusCode::NOT_FOUND);
    let store = site.store();
    utc(&store);
    todo(&store, "due", Some(later(1)), false);
    let then = Timestamp::now() + SignedDuration::from_mins(5);
    assert_eq!(site.app.take_reminders(then).unwrap(), None);
    assert!(store.reminder_keys().unwrap().is_empty());
}

#[tokio::test]
async fn the_widget_opens_and_pins_through_the_app() {
    let (site, shell) = app_site();
    let mut window = signed_in(&site).await;
    window.post("/widget/open", &[("path", "/tasks/abc")]).await;
    window
        .post("/widget/open", &[("path", "//elsewhere.example/x")])
        .await;
    assert_eq!(*shell.opened.lock().unwrap(), ["/tasks/abc", "/"]);
    assert!(site.app.widget().unwrap().shown);
    window.post("/widget/pin", &[("pinned", "1")]).await;
    assert!(site.app.widget().unwrap().pinned);
    let settings = window.get("/settings").await.body;
    assert!(settings.contains("Windows widget") && settings.contains("Reminders"));
    window
        .post("/settings/widget", &[("autostart", "on")])
        .await;
    let widget = site.app.widget().unwrap();
    assert!(!widget.shown && !widget.pinned);
    assert!(*shell.autostart.lock().unwrap());
    assert!(*shell.applied.lock().unwrap() >= 2);
}

fn titles(message: Option<todo_hub_core::remind::Message>) -> String {
    message.map_or(String::new(), |m| format!("{}\n{}", m.title, m.body))
}

#[tokio::test]
async fn a_reminder_comes_once_also_after_a_restart_and_not_for_what_is_done_or_gone() {
    let (site, _) = app_site();
    let _window = signed_in(&site).await;
    let store = site.store();
    utc(&store);
    // Summaries are tried below.
    store.set_setting("remind_summary", "0").unwrap();
    // Reminding starts here.
    assert_eq!(site.app.take_reminders(Timestamp::now()).unwrap(), None);
    let kept = todo(&store, "kept", Some(later(10)), false);
    let done = todo(&store, "done", Some(later(10)), false);
    let gone = todo(&store, "gone", Some(later(10)), false);
    store.set_done(&done, true, now().date()).unwrap();
    store.delete_task(&gone).unwrap();
    let due = Timestamp::now() + SignedDuration::from_mins(11);
    assert_eq!(
        titles(site.app.take_reminders(due).unwrap())
            .split('\n')
            .next(),
        Some("kept")
    );
    assert_eq!(site.app.take_reminders(due).unwrap(), None);
    // A second program on the same data, as after a restart.
    assert!(!site.store().reminder_keys().unwrap().is_empty());

    // Moved: a new reminder.
    let mut data = store.task(&kept).unwrap().unwrap().data;
    let moved = later(20);
    data.due_date = Some(moved.date());
    data.due_time = Some(moved.time());
    store.update_task(&kept, &data).unwrap();
    assert_eq!(site.app.take_reminders(due).unwrap(), None);
    let after = Timestamp::now() + SignedDuration::from_mins(21);
    assert!(titles(site.app.take_reminders(after).unwrap()).starts_with("kept"));
}

#[tokio::test]
async fn missed_reminders_come_as_one_and_a_repeat_reminds_again() {
    let (site, _) = app_site();
    let _window = signed_in(&site).await;
    let store = site.store();
    utc(&store);
    store.set_setting("remind_summary", "0").unwrap();
    site.app.take_reminders(Timestamp::now()).unwrap();
    todo(&store, "one", Some(later(10)), false);
    todo(&store, "two", Some(later(30)), false);
    let repeating = todo(&store, "daily", Some(later(40)), false);
    let mut data = store.task(&repeating).unwrap().unwrap().data;
    data.repeat = todo_hub_core::Repeat::parse("every day");
    store.update_task(&repeating, &data).unwrap();
    let awake = Timestamp::now() + SignedDuration::from_hours(3);
    let message = site.app.take_reminders(awake).unwrap().unwrap();
    assert_eq!(message.title, "3 reminders");
    store.set_done(&repeating, true, now().date()).unwrap();
    let tomorrow = Timestamp::now() + SignedDuration::from_hours(25);
    assert!(titles(site.app.take_reminders(tomorrow).unwrap()).starts_with("daily"));
}

#[tokio::test]
async fn the_summary_counts_what_has_no_time_and_is_late() {
    let (site, _) = app_site();
    let _window = signed_in(&site).await;
    let store = site.store();
    utc(&store);
    store.set_setting("remind_since", "0").unwrap();
    let today = date(2030, 3, 10);
    for (title, day) in [("a", today), ("b", today), ("late", date(2030, 3, 1))] {
        store
            .add_task(&TaskData {
                title: title.into(),
                due_date: Some(day),
                ..TaskData::default()
            })
            .unwrap();
    }
    let at = |hour| {
        today
            .to_datetime(time(hour, 0, 0, 0))
            .to_zoned(TimeZone::UTC)
            .unwrap()
            .timestamp()
    };
    assert_eq!(site.app.take_reminders(at(8)).unwrap(), None);
    let summary = site.app.take_reminders(at(9)).unwrap().unwrap();
    assert_eq!(summary.body, "2 due today, 1 overdue");
    assert_eq!(site.app.take_reminders(at(10)).unwrap(), None);
    // Switched off.
    store.set_setting("remind_summary", "0").unwrap();
    let next = at(9) + SignedDuration::from_hours(24);
    assert_eq!(site.app.take_reminders(next).unwrap(), None);
}

#[tokio::test]
async fn reminder_settings_are_kept_and_checked() {
    let (site, _) = app_site();
    let mut window = signed_in(&site).await;
    window
        .post(
            "/settings/reminders",
            &[
                ("todo", "on"),
                ("todo_before", "5"),
                ("appointment_before", "999999"),
                ("summary_at", "07:30"),
                ("hide_titles", "on"),
            ],
        )
        .await;
    let settings = todo_hub_server::reminder_settings(&site.store()).unwrap();
    assert!(settings.todo && !settings.appointment && !settings.summary && settings.hide_titles);
    assert_eq!(
        (settings.todo_before, settings.appointment_before),
        (5, 1440)
    );
    assert_eq!(settings.summary_at, time(7, 30, 0, 0));
}

/// The calendar as an Apple account would have fetched it: one appointment, or none.
fn calendar(store: &Store, account: &str, start: Option<&Zoned>) {
    let found = todo_hub_store::FetchedCalendar {
        href: "/home/".into(),
        name: "Home".into(),
        marker: None,
        read: todo_hub_store::Read::All,
        present: start.iter().map(|_| "/home/1.ics".to_owned()).collect(),
        removed: Vec::new(),
        changed: start
            .iter()
            .map(|start| {
                let text = format!(
                    "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:invented-1\r\nSUMMARY:Visit\r\nDTSTART:{}\r\nDURATION:PT1H\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                    start.strftime("%Y%m%dT%H%M%SZ")
                );
                todo_hub_store::FetchedEvent {
                    href: "/home/1.ics".into(),
                    etag: start.to_string(),
                    uid: "invented-1".into(),
                    record: todo_hub_calendars::parse(&text)
                        .map(|record| serde_json::to_string(&record).unwrap()),
                }
            })
            .collect(),
    };
    store.apply_fetch(account, &[found]).unwrap();
}

#[tokio::test]
async fn an_appointment_is_announced_once_and_again_after_a_move_but_not_after_a_cancel() {
    let (site, _) = app_site();
    let _window = signed_in(&site).await;
    let store = site.store();
    utc(&store);
    store.set_setting("remind_summary", "0").unwrap();
    let account = store
        .calendar_account_id("apple", "someone@example.org")
        .unwrap();
    store
        .save_calendar_account(&account, "apple", "someone@example.org", "sealed")
        .unwrap();
    site.app.take_reminders(Timestamp::now()).unwrap();
    let start = later(60);
    calendar(&store, &account, Some(&start));
    let ahead = |minutes| Timestamp::now() + SignedDuration::from_mins(minutes);
    assert_eq!(site.app.take_reminders(ahead(40)).unwrap(), None);
    let message = site.app.take_reminders(ahead(50)).unwrap().unwrap();
    assert_eq!(message.title, "Visit");
    assert!(message.path.starts_with("/calendar?") && message.done.is_none());
    assert_eq!(site.app.take_reminders(ahead(50)).unwrap(), None);
    calendar(&store, &account, Some(&later(120)));
    assert_eq!(
        titles(site.app.take_reminders(ahead(110)).unwrap())
            .split('\n')
            .next(),
        Some("Visit")
    );
    calendar(&store, &account, Some(&later(180)));
    calendar(&store, &account, None);
    assert_eq!(site.app.take_reminders(ahead(170)).unwrap(), None);
}
