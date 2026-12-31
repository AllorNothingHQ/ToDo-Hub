//! The forms that change to-dos, lists and settings.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use todo_hub_core::{Priority, Repeat, Unit, parse_quick, resolve_hashes};
use todo_hub_store::TaskData;

use crate::auth::Session;
use crate::{App, Failure, pages, time_zone, today};

const TITLE_LIMIT: usize = 500;
const NOTES_LIMIT: usize = 20_000;
const NAME_LIMIT: usize = 100;
const TAG_LIMIT: usize = 20;

/// A path on this site, never another one.
pub fn local_path(path: Option<&str>) -> &str {
    path.filter(|path| {
        path.starts_with('/')
            && !path.starts_with("//")
            && path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
    })
    .unwrap_or("/")
}

/// Where to go after a form.
fn back(path: Option<&str>) -> Redirect {
    Redirect::to(local_path(path))
}

/// Trimmed and cut to `limit` characters.
pub fn cut(text: &str, limit: usize) -> String {
    text.trim().chars().take(limit).collect()
}

pub fn tags(words: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for word in words {
        let tag = cut(word.trim_start_matches(['#', '@']), NAME_LIMIT);
        let known = tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
        if !tag.is_empty() && !known && tags.len() < TAG_LIMIT {
            tags.push(tag);
        }
    }
    tags
}

#[derive(Deserialize)]
pub struct AddForm {
    text: String,
    list: Option<String>,
    /// Set on the Today page: a to-do without a date is due today.
    today: Option<String>,
    back: Option<String>,
}

pub async fn add_task(
    State(app): State<Arc<App>>,
    Form(form): Form<AddForm>,
) -> Result<Response, Failure> {
    let text = cut(&form.text, TITLE_LIMIT);
    if text.is_empty() {
        return Ok(back(form.back.as_deref()).into_response());
    }
    let store = app.store();
    let day = today(&time_zone(&store)?);
    let quick = parse_quick(&text, day);
    let lists = store.lists()?;
    let names: Vec<String> = lists.iter().map(|list| list.name.clone()).collect();
    let (chosen, from_hashes) = resolve_hashes(&quick.hashes, &names);
    let list_id = chosen.map(|index| lists[index].id.clone()).or_else(|| {
        form.list
            .filter(|id| lists.iter().any(|list| &list.id == id))
    });
    store.add_task(&TaskData {
        list_id,
        // "tomorrow" alone is still a to-do called "tomorrow".
        title: if quick.title.is_empty() {
            text.clone()
        } else {
            quick.title
        },
        notes: String::new(),
        priority: quick.priority,
        due_date: quick.due_date.or_else(|| form.today.map(|_| day)),
        due_time: quick.due_time,
        repeat: quick.repeat,
        tags: tags(from_hashes.into_iter().chain(quick.tags)),
    })?;
    app.came_from(form.back.as_deref());
    Ok(back(form.back.as_deref()).into_response())
}

/// The fields of the edit page as text, as the page shows them.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct EditValues {
    pub title: String,
    pub notes: String,
    pub list: String,
    pub tags: String,
    pub priority: String,
    pub date: String,
    pub time: String,
    pub every: String,
    pub unit: String,
}

impl EditValues {
    pub fn of(data: &TaskData) -> Self {
        Self {
            title: data.title.clone(),
            notes: data.notes.clone(),
            list: data.list_id.clone().unwrap_or_default(),
            tags: data.tags.join(", "),
            priority: data.priority.number().to_string(),
            date: data.due_date.map(|d| d.to_string()).unwrap_or_default(),
            time: data
                .due_time
                .map(|t| t.strftime("%H:%M").to_string())
                .unwrap_or_default(),
            every: data.repeat.map_or(1, |r| r.every).to_string(),
            unit: data
                .repeat
                .map(|r| r.unit.word().to_owned())
                .unwrap_or_default(),
        }
    }

    /// Takes the current value for every field the page did not change, so that saving an old
    /// page does not undo what arrived since it was opened.
    fn keep_untouched(&mut self, shown: &Self, current: Self) {
        self.notes = self.notes.replace("\r\n", "\n");
        for (typed, shown, current) in [
            (&mut self.title, &shown.title, current.title),
            (&mut self.notes, &shown.notes, current.notes),
            (&mut self.list, &shown.list, current.list),
            (&mut self.tags, &shown.tags, current.tags),
            (&mut self.priority, &shown.priority, current.priority),
            (&mut self.date, &shown.date, current.date),
            (&mut self.time, &shown.time, current.time),
            (&mut self.every, &shown.every, current.every),
            (&mut self.unit, &shown.unit, current.unit),
        ] {
            if typed == shown {
                *typed = current;
            }
        }
    }
}

#[derive(Deserialize)]
pub struct EditForm {
    title: String,
    notes: String,
    list: String,
    tags: String,
    priority: String,
    date: String,
    time: String,
    every: String,
    unit: String,
    /// What the page showed when it was opened, as JSON.
    was: Option<String>,
    back: Option<String>,
}

pub async fn edit_task(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<EditForm>,
) -> Result<Response, Failure> {
    let store = app.store();
    let Some(task) = store.task(&id)? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let day = today(&time_zone(&store)?);
    let mut values = EditValues {
        title: form.title,
        notes: form.notes,
        list: form.list,
        tags: form.tags,
        priority: form.priority,
        date: form.date,
        time: form.time,
        every: form.every,
        unit: form.unit,
    };
    if let Some(shown) = form.was.and_then(|was| serde_json::from_str(&was).ok()) {
        values.keep_untouched(&shown, EditValues::of(&task.data));
    }
    let title = cut(&values.title, TITLE_LIMIT);
    let repeat = Unit::from_word(&values.unit)
        .and_then(|unit| Repeat::new(values.every.trim().parse().unwrap_or(1), unit));
    let time = values
        .time
        .get(..5)
        .and_then(|time| time.parse::<Time>().ok());
    // A time or a repeat without a date means today.
    let date = values
        .date
        .parse::<Date>()
        .ok()
        .filter(|date| date.year() >= 1900)
        .or_else(|| (time.is_some() || repeat.is_some()).then_some(day));
    // Keep the day a monthly rule started on unless the rule or the date changed.
    let repeat = repeat.map(|rule| match (task.data.repeat, date) {
        (Some(old), _)
            if old.unit == rule.unit && old.every == rule.every && task.data.due_date == date =>
        {
            old
        }
        (_, Some(date)) => rule.anchored(date),
        _ => rule,
    });
    store.update_task(
        &id,
        &TaskData {
            list_id: store
                .lists()?
                .into_iter()
                .map(|list| list.id)
                .find(|list| *list == values.list),
            title: if title.is_empty() {
                task.data.title.clone()
            } else {
                title
            },
            notes: cut(&values.notes.replace("\r\n", "\n"), NOTES_LIMIT),
            priority: Priority::from_number(values.priority.parse().unwrap_or_default()),
            due_date: date,
            due_time: time,
            repeat,
            tags: tags(values.tags.split([',', ' ']).map(str::to_owned)),
        },
    )?;
    Ok(back(form.back.as_deref()).into_response())
}

#[derive(Deserialize)]
pub struct DoneForm {
    done: String,
    back: Option<String>,
}

pub async fn set_done(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<DoneForm>,
) -> Result<Response, Failure> {
    let store = app.store();
    let day = today(&time_zone(&store)?);
    store.set_done(&id, form.done == "1", day)?;
    app.came_from(form.back.as_deref());
    // The page's script keeps the row where it is and only needs to know that it worked.
    if headers.contains_key("x-aon-request") {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(back(form.back.as_deref()).into_response())
}

#[derive(Deserialize)]
pub struct BackForm {
    back: Option<String>,
}

pub async fn delete_task(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<BackForm>,
) -> Result<Response, Failure> {
    app.store().delete_task(&id)?;
    Ok(back(form.back.as_deref()).into_response())
}

#[derive(Deserialize)]
pub struct NameForm {
    name: String,
}

pub async fn add_list(
    State(app): State<Arc<App>>,
    Form(form): Form<NameForm>,
) -> Result<Response, Failure> {
    let name = cut(&form.name, NAME_LIMIT);
    if name.is_empty() {
        return Ok(Redirect::to("/lists").into_response());
    }
    let store = app.store();
    let known = store
        .lists()?
        .into_iter()
        .find(|list| list.name.to_lowercase() == name.to_lowercase());
    let id = match known {
        Some(list) => list.id,
        None => store.add_list(&name)?,
    };
    Ok(Redirect::to(&format!("/lists/{id}")).into_response())
}

pub async fn rename_list(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<NameForm>,
) -> Result<Response, Failure> {
    let name = cut(&form.name, NAME_LIMIT);
    let store = app.store();
    if !store.lists()?.iter().any(|list| list.id == id) {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if !name.is_empty() {
        store.rename_list(&id, &name)?;
    }
    Ok(Redirect::to(&format!("/lists/{id}")).into_response())
}

pub async fn delete_list(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    app.store().delete_list(&id)?;
    Ok(Redirect::to("/lists").into_response())
}

#[derive(Deserialize)]
pub struct SettingsForm {
    timezone: String,
    theme: String,
}

pub async fn save_settings(
    State(app): State<Arc<App>>,
    Extension(session): Extension<Session>,
    Form(form): Form<SettingsForm>,
) -> Result<Response, Failure> {
    let zone = form.timezone.trim();
    if !zone.is_empty() && TimeZone::get(zone).is_err() {
        let message = "That time zone is not known. Pick one from the list, or leave it empty.";
        let page = pages::settings(&app, &session.user, pages::Notice::Text(message))?;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response());
    }
    let theme = match form.theme.as_str() {
        theme @ ("light" | "dark") => theme,
        _ => "",
    };
    let store = app.store();
    store.set_setting("timezone", zone)?;
    store.set_setting("theme", theme)?;
    if let Some(desktop) = &app.desktop {
        desktop.shell.apply();
    }
    Ok(Redirect::to("/settings").into_response())
}

pub async fn add_pc(
    State(app): State<Arc<App>>,
    Extension(session): Extension<Session>,
) -> Result<Response, Failure> {
    let code = app.new_pairing_code();
    Ok(pages::settings(&app, &session.user, pages::Notice::Code(&code))?.into_response())
}

pub async fn remove_pc(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    app.store().remove_device(&id)?;
    tracing::info!("a PC was removed");
    Ok(Redirect::to("/settings").into_response())
}

#[derive(Deserialize)]
pub struct ConnectForm {
    address: String,
    code: String,
    name: String,
}

pub async fn connect(
    State(app): State<Arc<App>>,
    Extension(session): Extension<Session>,
    Form(form): Form<ConnectForm>,
) -> Result<Response, Failure> {
    let Some(link) = app.desktop.as_ref().map(|desktop| desktop.link.clone()) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let name = cut(&form.name, NAME_LIMIT);
    let answer = tokio::task::spawn_blocking(move || {
        link.connect(form.address.trim(), form.code.trim(), &name)
    })
    .await?;
    match answer {
        Ok(()) => Ok(Redirect::to("/settings").into_response()),
        Err(problem) => {
            let page = pages::settings(&app, &session.user, pages::Notice::Text(&problem))?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
        }
    }
}

pub async fn disconnect(State(app): State<Arc<App>>) -> Result<Response, Failure> {
    if let Some(desktop) = &app.desktop {
        desktop.link.disconnect().map_err(anyhow::Error::msg)?;
    }
    Ok(Redirect::to("/settings").into_response())
}
