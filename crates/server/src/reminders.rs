//! What the Windows app has to remind of, from the database, and the settings for it. When a
//! reminder is due is decided in `todo_hub_core::remind`.

use std::sync::Arc;

use axum::extract::{Form, State};
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};
use maud::{Html, html};
use serde::Deserialize;
use todo_hub_core::remind::{
    Candidate, Kind, Message, Settings, Summary, due, message, summary_day, summary_key,
};
use todo_hub_store::{Asked, LineState, Store};

use crate::calendars::{appointments, load};
use crate::notes::{self, Item};
use crate::{App, Failure, time_zone};

/// When reminding started on this computer.
const SINCE: &str = "remind_since";
/// The longest a reminder comes ahead, in minutes.
const BEFORE_AT_MOST: u32 = 24 * 60;

pub fn reminder_settings(store: &Store) -> anyhow::Result<Settings> {
    let default = Settings::default();
    let on = |name: &str, or: bool| -> anyhow::Result<bool> {
        Ok(store.setting(name)?.map_or(or, |value| value == "1"))
    };
    let minutes = |name: &str, or: u32| -> anyhow::Result<u32> {
        Ok(store
            .setting(name)?
            .and_then(|value| value.parse().ok())
            .map_or(or, |value: u32| value.min(BEFORE_AT_MOST)))
    };
    Ok(Settings {
        todo: on("remind_todo", default.todo)?,
        appointment: on("remind_appointment", default.appointment)?,
        summary: on("remind_summary", default.summary)?,
        todo_before: minutes("remind_todo_before", default.todo_before)?,
        appointment_before: minutes("remind_appointment_before", default.appointment_before)?,
        summary_at: store
            .setting("remind_summary_at")?
            .and_then(|value| value.parse().ok())
            .unwrap_or(default.summary_at),
        hide_titles: on("remind_hide_titles", default.hide_titles)?,
    })
}

/// A vault task that is open and not waiting to be ticked.
pub fn vault_open(item: &Item) -> bool {
    item.task.state == LineState::Open && !item.waiting(Some(Asked::Tick))
}

fn moment(day: Date, time: Time, zone: &TimeZone) -> Option<Timestamp> {
    Some(
        day.to_datetime(time)
            .to_zoned(zone.clone())
            .ok()?
            .timestamp(),
    )
}

fn todos(
    store: &Store,
    zone: &TimeZone,
    now: Timestamp,
    settings: &Settings,
) -> anyhow::Result<Vec<Candidate>> {
    let before = SignedDuration::from_mins(settings.todo_before.into());
    let today = now.to_zoned(zone.clone()).date();
    let around = today.saturating_sub(2.days())..=today.saturating_add(2.days());
    let mut found = Vec::new();
    for task in store.open_tasks()? {
        let (Some(day), Some(time)) = (task.data.due_date, task.data.due_time) else {
            continue;
        };
        if !around.contains(&day) {
            continue;
        }
        let Some(event) = moment(day, time, zone) else {
            continue;
        };
        let set_at = store
            .due_set_at(&task.id)?
            .and_then(|at| Timestamp::from_millisecond(at).ok());
        found.push(Candidate {
            // The wall time: a change of time zone brings no second reminder.
            key: format!("task:{}:{day}T{time}", task.id),
            kind: Kind::Todo,
            id: task.id,
            title: task.data.title,
            event,
            before,
            set_at,
            day,
            time,
        });
    }
    Ok(found)
}

fn coming(
    store: &Store,
    zone: &TimeZone,
    now: Timestamp,
    settings: &Settings,
) -> anyhow::Result<Vec<Candidate>> {
    let before = SignedDuration::from_mins(settings.appointment_before.into());
    let today = now.to_zoned(zone.clone()).date();
    let kept = load(store)?;
    let found = appointments(
        &kept,
        today.saturating_sub(1.day()),
        today.saturating_add(2.days()),
        zone,
    );
    Ok(found
        .into_iter()
        .filter_map(|a| {
            let (day, time) = (a.what.first, a.what.start?);
            let event = moment(day, time, zone)?;
            Some(Candidate {
                key: format!("event:{}:{}", a.key, event.as_second()),
                kind: Kind::Appointment,
                id: a.key,
                title: a.what.title,
                event,
                before,
                set_at: None,
                day,
                time,
            })
        })
        .collect())
}

impl App {
    /// The notification to show now, if any. What it holds is noted first, so it comes once.
    /// Only the Windows app reminds.
    pub fn take_reminders(&self, now: Timestamp) -> anyhow::Result<Option<Message>> {
        if self.desktop.is_none() {
            return Ok(None);
        }
        // Before the lock: it reads the database itself.
        let vault = notes::load(self)?;
        let store = self.store();
        // Nothing is due before the account is claimed.
        if store.unclaimed_user(&self.auth_username)?.is_some() {
            return Ok(None);
        }
        let zone = time_zone(&store)?;
        let settings = reminder_settings(&store)?;
        let since = store
            .setting(SINCE)?
            .and_then(|at| at.parse::<i64>().ok())
            .and_then(|at| Timestamp::from_millisecond(at).ok())
            .filter(|since| *since <= now);
        let since = match since {
            Some(since) => since,
            // The first time, or the clock was set back past it.
            None => {
                store.set_setting(SINCE, &now.as_millisecond().to_string())?;
                now
            }
        };
        let sent = store.reminder_keys()?;
        let mut candidates = todos(&store, &zone, now, &settings)?;
        candidates.extend(coming(&store, &zone, now, &settings)?);
        let mut found = due(now, since, &candidates, &sent);
        // Noted also for a kind that is off: switching it on brings nothing old.
        let mut keys: Vec<String> = found.iter().map(|c| c.key.clone()).collect();
        found.retain(|c| match c.kind {
            Kind::Todo => settings.todo,
            Kind::Appointment => settings.appointment,
        });

        let local = now.to_zoned(zone.clone());
        let mut summary = None;
        if let Some(day) = summary_day(&local, settings.summary_at, since, &sent) {
            keys.push(summary_key(day));
            if settings.summary {
                let mut counted = Summary::default();
                let mut count = |due: Option<Date>, timed: bool| match due {
                    Some(due) if due < day => counted.overdue += 1,
                    // With a time, it has a reminder of its own.
                    Some(due) if due == day && !timed => counted.today += 1,
                    _ => {}
                };
                for task in store.open_tasks()? {
                    count(task.data.due_date, task.data.due_time.is_some());
                }
                for item in vault.iter().filter(|item| vault_open(item)) {
                    count(item.task.meta.due, false);
                }
                summary = Some(counted);
            }
        }
        if !keys.is_empty() {
            store.mark_reminded(&keys, now.as_millisecond())?;
        }
        Ok(message(&found, summary, &settings))
    }
}

pub fn settings_part(app: &App) -> anyhow::Result<Html> {
    if app.desktop.is_none() {
        return Ok(html! {});
    }
    let settings = reminder_settings(&app.store())?;
    let check = |name: &str, on: bool, words: &str| {
        html! { label.check { input type="checkbox" name=(name) checked[on]; (words) } }
    };
    Ok(html! {
        h2 { "Reminders" }
        form.panel.fields method="post" action="/settings/reminders" {
            p.muted { "Windows notifications from this computer while ToDo-Hub runs, also in the tray. A second PC with ToDo-Hub reminds too." }
            (check("todo", settings.todo, "To-dos with a due time"))
            label { span { "Minutes before the time" } input type="number" name="todo_before" min="0" max="1440" value=(settings.todo_before); }
            (check("appointment", settings.appointment, "Appointments with a time"))
            label { span { "Minutes before the start" } input type="number" name="appointment_before" min="0" max="1440" value=(settings.appointment_before); }
            (check("summary", settings.summary, "Once a day: what is due without a time, and what is overdue"))
            label { span { "Time of the daily reminder" } input type="time" name="summary_at" value=(settings.summary_at.strftime("%H:%M").to_string()) required; }
            (check("hide_titles", settings.hide_titles, "Say only how many, not what (notifications can show on the lock screen)"))
            div.buttons { button { "Save" } }
        }
    })
}

#[derive(Deserialize)]
pub struct ReminderForm {
    todo: Option<String>,
    appointment: Option<String>,
    summary: Option<String>,
    todo_before: String,
    appointment_before: String,
    summary_at: String,
    hide_titles: Option<String>,
}

pub async fn save_settings(
    State(app): State<Arc<App>>,
    Form(form): Form<ReminderForm>,
) -> Result<Response, Failure> {
    let store = app.store();
    let flag = |value: &Option<String>| if value.is_some() { "1" } else { "0" };
    store.set_setting("remind_todo", flag(&form.todo))?;
    store.set_setting("remind_appointment", flag(&form.appointment))?;
    store.set_setting("remind_summary", flag(&form.summary))?;
    store.set_setting("remind_hide_titles", flag(&form.hide_titles))?;
    for (name, value) in [
        ("remind_todo_before", &form.todo_before),
        ("remind_appointment_before", &form.appointment_before),
    ] {
        if let Ok(minutes) = value.trim().parse::<u32>() {
            store.set_setting(name, &minutes.min(BEFORE_AT_MOST).to_string())?;
        }
    }
    if let Some(time) = form.summary_at.get(..5)
        && time.parse::<Time>().is_ok()
    {
        store.set_setting("remind_summary_at", time)?;
    }
    Ok(Redirect::to("/settings").into_response())
}
