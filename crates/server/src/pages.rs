//! The pages. maud escapes everything that is not written here.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maud::{DOCTYPE, Html, html};
use serde::Deserialize;
use todo_hub_core::{Priority, Unit, due_words, long_day_words, short_day_words};
use todo_hub_store::{Device, List, Task, User};

use crate::actions::{EditValues, local_path};
use crate::auth::Session;
use crate::calendar_pages::{self, count_on};
use crate::calendars::{appointments, load};
use crate::notes::{self, Item};
use crate::{App, Failure, LinkStatus, date_in, time_zone, today};

/// Ticked to-dos shown under a list, at most.
const DONE_SHOWN: usize = 30;
/// Ticked to-dos read from the database.
const DONE_READ: u32 = 500;
/// Earlier values shown on the edit page, at most.
const EARLIER_SHOWN: usize = 30;

/// What every signed-in page needs.
pub struct View {
    lists: Vec<List>,
    pub open: Vec<Task>,
    done: Vec<Task>,
    pub zone: TimeZone,
    pub today: Date,
    pub theme: String,
    /// The path of the page, where its forms come back to.
    pub path: String,
    pub vault: Vec<Item>,
    /// In the app: what the sidebar says about sync.
    pub sync: Option<String>,
    /// Finds from mail that wait.
    review: usize,
}

impl View {
    pub fn load(app: &App, path: impl Into<String>) -> anyhow::Result<Self> {
        // Before the lock: the app's answer may read the database itself.
        let status = app.desktop.as_ref().map(|desktop| desktop.link.status());
        let vault = notes::load(app)?;
        let store = app.store();
        let zone = time_zone(&store)?;
        let review = crate::mail_pages::waiting_count(&store, today(&zone))?;
        Ok(Self {
            review,
            vault,
            lists: store.lists()?,
            sync: status.and_then(|status| status.line(&zone)),
            open: store.open_tasks()?,
            done: store.done_tasks(DONE_READ)?,
            today: today(&zone),
            zone,
            theme: store.setting("theme")?.unwrap_or_default(),
            path: path.into(),
        })
    }

    fn list_name(&self, id: Option<&str>) -> &str {
        self.lists
            .iter()
            .find(|list| Some(list.id.as_str()) == id)
            .map_or("Inbox", |list| &list.name)
    }
}

/// Keeps a path segment a path segment.
pub fn segment(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn document(title: &str, theme: &str, body: Html) -> Html {
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[Some(theme).filter(|t| !t.is_empty())] {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · ToDo-Hub" }
                link rel="stylesheet" href="/app.css";
                script src="/app.js" defer {}
            }
            body { (body) }
        }
    }
}

fn brand() -> Html {
    html! {
        a.brand href="/" {
            svg viewBox="0 0 18 18" aria-hidden="true" {
                rect x="1" y="1" width="16" height="16" rx="4" fill="var(--accent)" {}
                path d="M5 9.2l2.8 2.8L13 6.5" fill="none" stroke="var(--accent-text)" stroke-width="2" {}
            }
            "ToDo-Hub"
        }
    }
}

fn nav_link(path: &str, current: &str, name: &str, count: usize) -> Html {
    let on = path == current;
    html! {
        a href=(path) class=[on.then_some("on")] aria-current=[on.then_some("page")] {
            (name)
            @if count > 0 { span { (count) } }
        }
    }
}

pub fn shell(view: &View, title: &str, main: Html) -> Html {
    let due = view
        .open
        .iter()
        .filter(|t| t.data.due_date.is_some_and(|d| d <= view.today))
        .count()
        + view
            .vault
            .iter()
            .filter(|i| i.open() && i.task.meta.due.is_some_and(|d| d <= view.today))
            .count();
    let count = |id: Option<&str>| {
        view.open
            .iter()
            .filter(|t| t.data.list_id.as_deref() == id)
            .count()
    };
    let path = &view.path;
    document(
        title,
        &view.theme,
        html! {
            div.shell {
                aside.side {
                    (brand())
                    nav aria-label="Sections" {
                        (nav_link("/", path, "Today", due))
                        (nav_link("/upcoming", path, "Upcoming", 0))
                        (nav_link("/calendar", path.split('?').next().unwrap_or_default(), "Calendar", 0))
                        (nav_link("/lists", path, "Lists", 0))
                        (nav_link("/vault", path, "Vault", view.vault.iter().filter(|i| i.open()).count()))
                        (nav_link("/review", path, "Review", view.review))
                        (nav_link("/accounts", path, "Accounts", 0))
                        (nav_link("/settings", path, "Settings", 0))
                    }
                    @if !view.lists.is_empty() {
                        h3 { "Lists" }
                        nav aria-label="Lists" {
                            @for list in &view.lists {
                                (nav_link(&format!("/lists/{}", list.id), path, &list.name, count(Some(&list.id))))
                            }
                        }
                    }
                    @if let Some(line) = &view.sync { p.sync role="status" { (line) } }
                }
                main { (main) }
            }
        },
    )
}

fn quick_form(view: &View, list: Option<&str>, due_today: bool) -> Html {
    html! {
        form.quick method="post" action="/tasks" {
            input name="text" aria-label="New to-do" required maxlength="500" autocomplete="off"
                placeholder="Add a to-do, for example: buy milk Monday 9:00 #errands";
            input type="hidden" name="back" value=(view.path);
            @if let Some(list) = list { input type="hidden" name="list" value=(list); }
            @if due_today { input type="hidden" name="today" value="1"; }
            button { "Add" }
        }
    }
}

const HINT: &str =
    "Words it reads: today, Monday, 14 January, 9:00, every 3 days, #list or #tag, @tag, !high.";

/// One to-do: tick box, title, then date, source, tags and priority.
pub fn task_row(view: &View, task: &Task, show_list: bool) -> Html {
    let data = &task.data;
    let done = task.done_at.is_some();
    let late = !done && data.due_date.is_some_and(|d| d < view.today);
    html! {
        li.row.done[done] {
            form.tick method="post" action={ "/tasks/" (task.id) "/done" } {
                input type="hidden" name="back" value=(view.path);
                input type="hidden" name="done" value=(if done { "0" } else { "1" });
                input type="checkbox" aria-label=(data.title) checked[done];
                noscript { button.quiet { (if done { "Untick" } else { "Tick" }) } }
            }
            div.body {
                a.title href={ "/tasks/" (task.id) "?back=" (segment(&view.path)) } { (data.title) }
                div.meta {
                    @if let Some(day) = data.due_date {
                        @if done {
                            span { (short_day_words(day, view.today)) }
                        } @else {
                            span.late[late] { (due_words(day, data.due_time, view.today)) }
                        }
                    }
                    @if let Some(repeat) = data.repeat { span { (repeat.words()) } }
                    @if show_list && data.list_id.is_some() {
                        span { (view.list_name(data.list_id.as_deref())) }
                    }
                    @for tag in &data.tags {
                        a.tag href={ "/tags/" (segment(tag)) } { (tag) }
                    }
                    @if data.priority != Priority::None { span { (data.priority.word()) } }
                }
                @if !data.notes.is_empty() { div.note { (data.notes) } }
            }
        }
    }
}

fn panel(view: &View, tasks: &[&Task], show_list: bool) -> Html {
    html! {
        ul.panel {
            @for task in tasks { (task_row(view, task, show_list)) }
        }
    }
}

fn done_group(view: &View, title: &str, tasks: &[&Task], show_list: bool) -> Html {
    done_with_vault(view, title, tasks, &[], show_list)
}

fn done_with_vault(
    view: &View,
    title: &str,
    tasks: &[&Task],
    vault: &[&Item],
    show_list: bool,
) -> Html {
    html! {
        @if !tasks.is_empty() || !vault.is_empty() {
            details.group {
                summary { (title) " " span.muted { (tasks.len() + vault.len()) } }
                (mixed(view, tasks, vault, show_list))
            }
        }
    }
}

/// Own to-dos and vault tasks in one list.
fn mixed(view: &View, tasks: &[&Task], vault: &[&Item], show_list: bool) -> Html {
    html! {
        ul.panel {
            @for task in tasks { (task_row(view, task, show_list)) }
            @for item in vault { (notes::row(view, item, true)) }
        }
    }
}

/// The dated or starred vault tasks whose date fits.
fn vault_on(view: &View, fits: impl Fn(Option<Date>) -> bool) -> Vec<&Item> {
    view.vault
        .iter()
        .filter(|i| i.open() && i.flagged() && fits(i.task.meta.due))
        .collect()
}

pub async fn today_page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    let view = View::load(&app, "/")?;
    let day = view.today;
    let overdue: Vec<&Task> = view
        .open
        .iter()
        .filter(|t| t.data.due_date.is_some_and(|d| d < day))
        .collect();
    let todo: Vec<&Task> = view
        .open
        .iter()
        .filter(|t| t.data.due_date == Some(day))
        .collect();
    let done: Vec<&Task> = view
        .done
        .iter()
        .filter(|t| t.done_at.is_some_and(|at| date_in(&view.zone, at) == day))
        .collect();
    let late = vault_on(&view, |due| due.is_some_and(|d| d < day));
    // Starred without a date counts as today.
    let now = vault_on(&view, |due| due.is_none_or(|d| d == day));
    let ticked: Vec<&Item> = view
        .vault
        .iter()
        .filter(|i| !i.open() && i.flagged())
        .filter(|i| {
            i.task
                .done_at
                .is_some_and(|at| date_in(&view.zone, at) == day)
        })
        .collect();
    let kept = load(&app.store())?;
    let found = appointments(&kept, day, day, &view.zone);
    let main = html! {
        div.top { h1 { "Today" } span.muted { (long_day_words(day)) } }
        (quick_form(&view, None, true))
        p.hint { (HINT) }
        @if !found.is_empty() {
            h2 { "Appointments " span { (count_on(&found, day)) } }
            (calendar_pages::day_panel(&found, day))
        }
        @if !overdue.is_empty() || !late.is_empty() {
            h2.late { "Overdue " span { (overdue.len() + late.len()) } }
            (mixed(&view, &overdue, &late, true))
        }
        @if !todo.is_empty() || !now.is_empty() {
            h2 { "To do " span { (todo.len() + now.len()) } }
            (mixed(&view, &todo, &now, true))
        }
        @if overdue.is_empty() && todo.is_empty() && late.is_empty() && now.is_empty() && found.is_empty() {
            p.empty { "Nothing due. To-dos for today and late ones show up here; add one above." }
        }
        (done_with_vault(&view, "Done today", &done, &ticked, true))
    };
    Ok(shell(&view, "Today", main))
}

pub async fn upcoming_page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    let view = View::load(&app, "/upcoming")?;
    let mut days: Vec<(Date, Vec<&Task>)> = Vec::new();
    let later = vault_on(&view, |due| due.is_some_and(|d| d > view.today));
    let mut dates: Vec<Date> = view
        .open
        .iter()
        .filter_map(|t| t.data.due_date)
        .filter(|d| *d > view.today)
        .chain(later.iter().filter_map(|i| i.task.meta.due))
        .collect();
    let (first, last) = calendar_pages::upcoming_window(view.today);
    let kept = load(&app.store())?;
    let found = appointments(&kept, first, last, &view.zone);
    for appointment in &found {
        let mut day = appointment.what.first.max(first);
        while day <= appointment.what.last.min(last) {
            dates.push(day);
            let Ok(next) = day.tomorrow() else { break };
            day = next;
        }
    }
    dates.sort();
    dates.dedup();
    for day in dates {
        // Already in date order.
        let tasks = view
            .open
            .iter()
            .filter(|t| t.data.due_date == Some(day))
            .collect();
        days.push((day, tasks));
    }
    let main = html! {
        div.top { h1 { "Upcoming" } }
        details.add { summary.button { "Add to-do" } (quick_form(&view, None, false)) p.hint { (HINT) } }
        @for (day, tasks) in &days {
            h2 {
                (short_day_words(*day, view.today))
                @if (*day - view.today).get_days() <= 6 {
                    " " span { (day.strftime("%-d %B").to_string()) }
                }
            }
            (calendar_pages::day_panel(&found, *day))
            @if !tasks.is_empty() || later.iter().any(|i| i.task.meta.due == Some(*day)) {
                (mixed(&view, tasks, &later.iter().copied().filter(|i| i.task.meta.due == Some(*day)).collect::<Vec<_>>(), true))
            }
        }
        @if days.is_empty() {
            p.empty { "To-dos with a later date and coming appointments show up here." }
        }
    };
    Ok(shell(&view, "Upcoming", main))
}

/// The Inbox (`list` is `None`) or one list.
fn list_view(view: &View, list: Option<&List>) -> Html {
    let id = list.map(|list| list.id.as_str());
    let name = list.map_or("Inbox", |list| &list.name);
    let here = |task: &&Task| task.data.list_id.as_deref() == id;
    let open: Vec<&Task> = view.open.iter().filter(here).collect();
    let done: Vec<&Task> = view.done.iter().filter(here).take(DONE_SHOWN).collect();
    let main = html! {
        div.top { h1 { (name) } }
        nav.filters aria-label="All lists" {
            (nav_link("/lists", &view.path, "Inbox", 0))
            @for other in &view.lists {
                (nav_link(&format!("/lists/{}", other.id), &view.path, &other.name, 0))
            }
        }
        div.tools {
            details.add { summary.button { "Add to-do" } (quick_form(view, id, false)) p.hint { (HINT) } }
            details.add {
                summary.button.quiet { "New list" }
                form.quick method="post" action="/lists" {
                    input name="name" aria-label="Name of the new list" required maxlength="100";
                    button { "Create" }
                }
            }
            @if let Some(list) = list {
                details.add {
                    summary.button.quiet { "Rename" }
                    form.quick method="post" action={ "/lists/" (list.id) } {
                        input name="name" aria-label="New name" value=(list.name) required maxlength="100";
                        button { "Save" }
                    }
                }
                form method="post" action={ "/lists/" (list.id) "/delete" }
                    data-confirm="Delete this list? Its to-dos move to the Inbox." {
                    button.quiet.danger { "Delete list" }
                }
            }
        }
        @if open.is_empty() {
            p.empty { "No open to-dos here." }
        } @else {
            (panel(view, &open, false))
        }
        (done_group(view, "Done", &done, false))
    };
    shell(view, name, main)
}

pub async fn inbox_page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    let view = View::load(&app, "/lists")?;
    Ok(list_view(&view, None))
}

pub async fn list_page(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    let view = View::load(&app, format!("/lists/{}", segment(&id)))?;
    let Some(list) = view.lists.iter().find(|list| list.id == id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    Ok(list_view(&view, Some(list)).into_response())
}

pub async fn tag_page(
    State(app): State<Arc<App>>,
    Path(tag): Path<String>,
) -> Result<Html, Failure> {
    let view = View::load(&app, format!("/tags/{}", segment(&tag)))?;
    let wanted = tag.to_lowercase();
    let tagged = |task: &&Task| task.data.tags.iter().any(|t| t.to_lowercase() == wanted);
    let open: Vec<&Task> = view.open.iter().filter(tagged).collect();
    let done: Vec<&Task> = view.done.iter().filter(tagged).take(DONE_SHOWN).collect();
    let noted: Vec<&Item> = view
        .vault
        .iter()
        .filter(|i| i.open() && i.task.meta.tags.iter().any(|t| t.to_lowercase() == wanted))
        .collect();
    let main = html! {
        div.top { h1 { "Tag: " (tag) } }
        @if open.is_empty() && noted.is_empty() {
            p.empty { "No open to-dos with this tag." }
        } @else {
            (mixed(&view, &open, &noted, true))
        }
        (done_group(&view, "Done", &done, true))
    };
    Ok(shell(&view, &tag, main))
}

#[derive(Deserialize)]
pub struct TaskQuery {
    back: Option<String>,
}

pub async fn task_page(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(query): Query<TaskQuery>,
) -> Result<Response, Failure> {
    let view = View::load(&app, "")?;
    let Some(task) = app.store().task(&id)? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let data = &task.data;
    // Checked again when the form is sent.
    let back = local_path(query.back.as_deref());
    let unit = data.repeat.map(|r| r.unit);
    let values = EditValues::of(data);
    let earlier = earlier_values(&app, &view, &id, &values)?;
    let main = html! {
        div.top { h1 { "Edit to-do" } }
        form.panel.fields method="post" action={ "/tasks/" (task.id) } {
            input type="hidden" name="back" value=(back);
            input type="hidden" name="was" value=(serde_json::to_string(&values)?);
            label { span { "Title" } input name="title" value=(values.title) required maxlength="500"; }
            label { span { "Notes" } textarea name="notes" rows="5" { (values.notes) } }
            label {
                span { "List" }
                select name="list" {
                    option value="" { "Inbox" }
                    @for list in &view.lists {
                        option value=(list.id) selected[values.list == list.id] { (list.name) }
                    }
                }
            }
            label { span { "Tags" } input name="tags" value=(values.tags); }
            label {
                span { "Priority" }
                select name="priority" {
                    @for priority in Priority::ALL {
                        option value=(priority.number()) selected[data.priority == priority] {
                            @if priority == Priority::None { "None" } @else { (priority.word()) }
                        }
                    }
                }
            }
            div.pair {
                label { span { "Date" } input type="date" name="date" value=(values.date); }
                label { span { "Time" } input type="time" name="time" value=(values.time); }
            }
            div.pair {
                label { span { "Repeat every" } input type="number" name="every" min="1" max="999" value=(values.every); }
                label {
                    span { "Unit" }
                    select name="unit" {
                        option value="" { "Does not repeat" }
                        @for (value, words) in [(Unit::Day, "days"), (Unit::Week, "weeks"), (Unit::Weekday, "weekdays"), (Unit::Month, "months"), (Unit::Year, "years")] {
                            option value=(value.word()) selected[unit == Some(value)] { (words) }
                        }
                    }
                }
            }
            div.buttons { button { "Save" } a.button.quiet href=(back) { "Cancel" } }
        }
        @if !earlier.is_empty() {
            details.group {
                summary { "Earlier values " span.muted { (earlier.len()) } }
                ul.panel {
                    @for (field, value, when) in &earlier {
                        li.row { div.body { div.was { (value) } div.meta { span { (field) } span { (when) } } } }
                    }
                }
            }
        }
        form.apart method="post" action={ "/tasks/" (task.id) "/delete" } data-confirm="Delete this to-do?" {
            input type="hidden" name="back" value=(back);
            button.quiet.danger { "Delete to-do" }
        }
    };
    Ok(shell(&view, "Edit to-do", main).into_response())
}

/// What the title, notes, date and time were before, the latest first: the field, the value and
/// when it was set.
fn earlier_values(
    app: &App,
    view: &View,
    id: &str,
    now: &EditValues,
) -> anyhow::Result<Vec<(&'static str, String, String)>> {
    let store = app.store();
    let mut earlier = Vec::new();
    for (field, name, current) in [
        ("title", "Title", &now.title),
        ("notes", "Notes", &now.notes),
        ("due_date", "Date", &now.date),
        ("due_time", "Time", &now.time),
    ] {
        for change in store.history(id, field)? {
            let value: Option<String> = serde_json::from_str(&change.value).unwrap_or_default();
            let Some(mut value) = value.filter(|value| !value.is_empty()) else {
                continue;
            };
            if field == "due_time" {
                value.truncate(5);
            }
            if value != *current {
                earlier.push((change.at, name, value));
            }
        }
    }
    earlier.sort_by_key(|change| std::cmp::Reverse(change.0));
    Ok(earlier
        .into_iter()
        .take(EARLIER_SHOWN)
        .map(|(at, name, value)| (name, value, moment(&view.zone, at, view.today)))
        .collect())
}

/// "Today 10:42", or the date before it.
pub fn moment(zone: &TimeZone, milliseconds: i64, today: Date) -> String {
    let when = jiff::Timestamp::from_millisecond(milliseconds)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(zone.clone());
    format!(
        "{} {}",
        short_day_words(when.date(), today),
        when.strftime("%H:%M")
    )
}

/// Asked by the page's script, to reload when something arrives from elsewhere.
#[derive(serde::Serialize)]
pub struct Version {
    version: i64,
    calendars: String,
    sync: Option<String>,
}

pub async fn version(State(app): State<Arc<App>>) -> Result<Json<Version>, Failure> {
    let status = app.desktop.as_ref().map(|desktop| desktop.link.status());
    let store = app.store();
    let zone = time_zone(&store)?;
    // The app's own look at the vault changes pages too.
    let noted = app
        .desktop
        .as_ref()
        .map_or(0, |desktop| desktop.notes.status().revision);
    Ok(Json(Version {
        version: store.remote_version()? + noted + app.elsewhere.load(Ordering::Relaxed),
        calendars: format!("{}/{}", store.calendar_rev()?, app.google_revision()),
        sync: status.and_then(|status| status.line(&zone)),
    }))
}

#[derive(Deserialize)]
pub struct SettingsQuery {
    saved: Option<String>,
}

pub async fn settings_page(
    State(app): State<Arc<App>>,
    Extension(session): Extension<Session>,
    Query(query): Query<SettingsQuery>,
) -> Result<Html, Failure> {
    let notice = if query.saved.as_deref() == Some("password") {
        Notice::Text(if app.desktop.is_some() {
            "Password changed."
        } else {
            "Password changed. Other browsers have to sign in again. Connected PCs stay connected."
        })
    } else {
        Notice::None
    };
    Ok(settings(&app, &session.user, notice)?)
}

/// What Settings has to say on top of itself.
#[derive(Clone, Copy)]
pub enum Notice<'a> {
    None,
    Text(&'a str),
    /// A new pairing code, shown this once.
    Code(&'a str),
}

pub fn settings(app: &App, user: &User, notice: Notice) -> anyhow::Result<Html> {
    let status = app.desktop.as_ref().map(|desktop| desktop.link.status());
    let devices = app.store().devices()?;
    let view = View::load(app, "/settings")?;
    let zone = app.store().setting("timezone")?.unwrap_or_default();
    let system = TimeZone::system().iana_name().unwrap_or("UTC").to_owned();
    let main = html! {
        div.top { h1 { "Settings" } }
        @if let Notice::Text(message) = notice { p.message role="status" { (message) } }
        @match &status {
            Some(status) => (sync_part(&view, status)),
            None => (pc_part(&view, &devices, notice)),
        }
        (notes::settings_part(app))
        (crate::widget::settings_part(app)?)
        (crate::reminders::settings_part(app)?)
        (crate::mail_pages::settings_part(app)?)
        h2 { "Dates and look" }
        form.panel.fields method="post" action="/settings" {
            label {
                span { "Time zone" }
                input name="timezone" list="zones" value=(zone) autocomplete="off"
                    placeholder={ (if app.desktop.is_some() { "This computer's: " } else { "This server's: " }) (system) };
                datalist id="zones" {
                    @for name in jiff::tz::db().available() { option value=(name.as_str()) {} }
                }
            }
            label {
                span { "Appearance" }
                select name="theme" {
                    @for (value, words) in [("", "Same as the device"), ("light", "Light"), ("dark", "Dark")] {
                        option value=(value) selected[view.theme == value] { (words) }
                    }
                }
            }
            div.buttons { button { "Save" } }
        }
        h2 { "Password for " (user.username) }
        form.panel.fields method="post" action="/settings/password" {
            input type="text" name="username" value=(user.username) autocomplete="username" hidden readonly;
            label { span { "Current password" } input type="password" name="current" required autocomplete="current-password"; }
            label { span { "New password, at least 12 characters" } input type="password" name="password" required minlength="12" autocomplete="new-password"; }
            label { span { "New password again" } input type="password" name="repeat" required minlength="12" autocomplete="new-password"; }
            div.buttons { button { "Change password" } }
        }
        @if app.desktop.is_none() {
            form.apart method="post" action="/logout" { button.quiet { "Sign out" } }
        }
    };
    Ok(shell(&view, "Settings", main))
}

/// On a server: the PCs that may sync with it.
fn pc_part(view: &View, devices: &[Device], notice: Notice) -> Html {
    html! {
        h2 { "PCs" }
        @if let Notice::Code(code) = notice {
            div.message role="status" {
                p { "In ToDo-Hub on the PC, open Settings, enter this server's address and this code. It works once, for ten minutes." }
                code class="code" { (code) }
            }
        }
        @if devices.is_empty() {
            p.muted { "No PC is connected. The Windows app keeps its to-dos in step with this server." }
        } @else {
            ul.panel {
                @for device in devices {
                    li.row {
                        div.body {
                            div.title { (device.name) }
                            div.meta {
                                span {
                                    @match device.last_used_at {
                                        Some(at) => { "Last seen " (moment(&view.zone, at, view.today)) },
                                        None => { "Not seen yet" },
                                    }
                                }
                            }
                        }
                        form method="post" action={ "/settings/pcs/" (device.id) "/remove" }
                            data-confirm="Remove this PC? It stops syncing until you connect it again." {
                            button.quiet.danger { "Remove" }
                        }
                    }
                }
            }
        }
        form.apart method="post" action="/settings/pcs" { button.quiet { "Add a PC" } }
    }
}

/// In the app: the server it syncs with.
fn sync_part(view: &View, status: &LinkStatus) -> Html {
    html! {
        h2 { "Sync" }
        @match &status.server {
            Some(server) => {
                div.panel.fields {
                    div { div.muted { "Server" } div { (server) } }
                    @if let Some(line) = status.line(&view.zone) { div { div.muted { "State" } div { (line) } } }
                    @if status.clock_differs() {
                        p.message.bad { "The clock of this computer and the server's differ by more than five minutes. Check both clocks." }
                    }
                    form method="post" action="/settings/sync/disconnect"
                        data-confirm="Disconnect? Your to-dos stay on this computer." {
                        button.quiet.danger { "Disconnect" }
                    }
                }
            },
            None => {
                form.panel.fields method="post" action="/settings/sync" {
                    p.muted { "Keep this computer and your ToDo-Hub server in step. On the server, open Settings and choose Add a PC." }
                    label { span { "Server address" } input name="address" required placeholder="http://my-server.local:20190" autocomplete="off"; }
                    label { span { "Code from the server" } input name="code" required autocomplete="off" autocapitalize="characters" placeholder="XXXX-XXXX-XXXX-XXXX"; }
                    label { span { "Name of this computer" } input name="name" required maxlength="100" value=(status.name); }
                    div.buttons { button { "Connect" } }
                }
            },
        }
    }
}

fn door(title: &str, error: Option<&str>, form: Html) -> Html {
    document(
        title,
        "",
        html! {
            main.door {
                (brand())
                h1 { (title) }
                @if let Some(error) = error { p.message.bad role="alert" { (error) } }
                (form)
            }
        },
    )
}

pub fn setup(username: &str, in_app: bool, error: Option<&str>) -> Html {
    door(
        "First login",
        error,
        html! {
            p {
                "Choose the password for " b { (username) } ". "
                @if in_app { "The setup code is filled in for you." } @else { "The setup code is in the server's log." }
            }
            form.panel.fields method="post" action="/setup" {
                input type="text" name="username" value=(username) autocomplete="username" hidden readonly;
                label { span { "Setup code" } input name="code" required autocomplete="off" autocapitalize="characters" placeholder="XXXX-XXXX-XXXX-XXXX"; }
                label { span { "Password, at least 12 characters" } input type="password" name="password" required minlength="12" autocomplete="new-password"; }
                label { span { "Password again" } input type="password" name="repeat" required minlength="12" autocomplete="new-password"; }
                div.buttons { button { "Set password" } }
            }
        },
    )
}

pub fn login(error: Option<&str>) -> Html {
    door(
        "Sign in",
        error,
        html! {
            form.panel.fields method="post" action="/login" {
                label { span { "Username" } input name="username" required autocomplete="username"; }
                label { span { "Password" } input type="password" name="password" required autocomplete="current-password"; }
                div.buttons { button { "Sign in" } }
            }
        },
    )
}
