//! The vault screen, the vault rows on other screens, and their forms. A tick or a note is only
//! asked for here; the Windows app that holds the vault carries it out (docs/vault.md).
//! Everything from a note is shown as text: maud escapes it.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::Date;
use maud::{Html, html};
use serde::Deserialize;
use todo_hub_core::{Priority, due_words, short_day_words};
use todo_hub_store::{Answer, Asked, LineState, Request, VaultMeta, VaultTask};

use crate::actions::{cut, local_path, tags};
use crate::auth::Session;
use crate::pages::{self, Notice, View, segment, shell};
use crate::{App, Failure, date_in, today};

/// The longest note a person can type.
const WORDS_LIMIT: usize = 500;
/// Notes added through ToDo-Hub shown under a task, at most.
const NOTES_SHOWN: usize = 3;

/// A vault task with what was asked for it.
pub struct Item {
    pub task: VaultTask,
    pub requests: Vec<Request>,
    /// Whether its PC may change notes.
    pub writing: bool,
}

impl Item {
    pub fn waiting(&self, kind: Option<Asked>) -> bool {
        self.requests
            .iter()
            .any(|r| r.answer.is_none() && kind.is_none_or(|k| r.ask.kind == k))
    }

    /// What went wrong with the latest thing asked for, until the person has seen it.
    fn problem(&self) -> Option<Answer> {
        self.requests
            .iter()
            .rev()
            .find(|r| !matches!(r.answer, None | Some(Answer::Cancelled)))
            .filter(|r| !r.dismissed && r.answer != Some(Answer::Done))
            .and_then(|r| r.answer)
    }

    /// Listed among the open tasks.
    pub fn open(&self) -> bool {
        self.task.state == LineState::Open || self.waiting(None) || self.problem().is_some()
    }

    /// Only dated or starred vault tasks reach Today and Upcoming.
    pub fn flagged(&self) -> bool {
        self.task.meta.due.is_some() || self.task.meta.starred
    }

    /// The note's file name.
    pub fn note_name(&self) -> &str {
        let file = self.task.note.rsplit('/').next().unwrap_or_default();
        file.strip_suffix(".md").unwrap_or(file)
    }

    /// The first two folders, which the section filter offers.
    fn section(&self) -> String {
        let mut parts: Vec<&str> = self.task.note.split('/').collect();
        parts.pop();
        parts.truncate(2);
        if parts.is_empty() {
            "Top folder".to_owned()
        } else {
            parts.join("/")
        }
    }
}

/// The vault tasks every screen needs.
pub fn load(app: &App) -> anyhow::Result<Vec<Item>> {
    let store = app.store();
    let vaults = store.vaults()?;
    let mut requests: std::collections::HashMap<String, Vec<Request>> = Default::default();
    for request in store.vault_requests()? {
        requests
            .entry(request.ask.task.clone())
            .or_default()
            .push(request);
    }
    Ok(store
        .vault_tasks()?
        .into_iter()
        .map(|task| Item {
            requests: requests.remove(&task.id).unwrap_or_default(),
            writing: vaults.get(&task.vault).is_some_and(|v| v.writing),
            task,
        })
        .collect())
}

fn note_lines(view: &View, item: &Item) -> Html {
    let shown: Vec<&Request> = item
        .requests
        .iter()
        .filter(|r| r.ask.kind == Asked::Note && matches!(r.answer, None | Some(Answer::Done)))
        .collect();
    html! {
        @for request in &shown[shown.len().saturating_sub(NOTES_SHOWN)..] {
            div.note {
                "Note "
                @if let Ok(day) = request.ask.date.parse::<Date>() { (short_day_words(day, view.today)) ": " }
                (request.ask.words)
            }
        }
    }
}

/// One vault task: tick box, text, then date, note, state, tags and priority.
pub fn row(view: &View, item: &Item, show_note: bool) -> Html {
    let task = &item.task;
    let ticking = item.waiting(Some(Asked::Tick));
    let done = task.state == LineState::Done && !item.waiting(None);
    let tickable = item.writing && (task.state == LineState::Open || ticking);
    let late = !done && task.meta.due.is_some_and(|d| d < view.today);
    let label = if task.text.is_empty() {
        "(no text)"
    } else {
        &task.text
    };
    let problem = item.problem();
    html! {
        li.row.done[done] {
            form.tick method="post" action={ "/vault/" (task.id) "/done" } data-reload {
                input type="hidden" name="back" value=(view.path);
                input type="hidden" name="done" value=(if done || ticking { "0" } else { "1" });
                input type="checkbox" aria-label=(label) checked[done || ticking] disabled[!tickable];
                noscript { @if tickable { button.quiet { (if ticking { "Untick" } else { "Tick" }) } } }
            }
            div.body {
                a.title href={ "/vault/" (task.id) "?back=" (segment(&view.path)) } { (label) }
                div.meta {
                    @if let Some(day) = task.meta.due {
                        span.late[late] { (due_words(day, None, view.today)) }
                    } @else if !show_note {
                        a href={ "/vault/" (task.id) "?back=" (segment(&view.path)) } { "Set date" }
                    }
                    @if show_note { span { "Vault: " (item.note_name()) } }
                    @if task.meta.starred { span { "Starred" } }
                    @if item.waiting(None) { span.badge.wait { "Waiting for PC" } }
                    @match problem {
                        Some(Answer::Changed) => {
                            span.badge.bad { "Changed in the vault" }
                            span { "This line is gone or no longer the only one like it, so nothing was written." }
                        }
                        Some(Answer::Failed) => {
                            span.badge.bad { "Not written" }
                            span { "The note could not be written." }
                        }
                        Some(Answer::Off) => {
                            span.badge.bad { "Not written" }
                            span { "Writing to the vault was off." }
                        }
                        _ => {}
                    }
                    @for tag in &task.meta.tags { a.tag href={ "/tags/" (segment(tag)) } { (tag) } }
                    @if task.meta.priority != Priority::None { span { (task.meta.priority.word()) } }
                }
                (note_lines(view, item))
                @if item.writing && task.state == LineState::Open {
                    details.add.under {
                        summary { "Add note" }
                        form.quick method="post" action={ "/vault/" (task.id) "/note" } {
                            input type="hidden" name="back" value=(view.path);
                            input name="words" aria-label={ "Note for: " (label) } required maxlength="500" autocomplete="off";
                            button { "Add" }
                        }
                    }
                }
            }
            @if problem.is_some() {
                form method="post" action={ "/vault/" (task.id) "/dismiss" } {
                    input type="hidden" name="back" value=(view.path);
                    button.quiet { @if task.state == LineState::Open { "OK" } @else { "Remove" } }
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub struct Find {
    #[serde(default)]
    q: String,
    #[serde(default)]
    section: String,
    #[serde(default)]
    date: String,
}

impl Find {
    fn takes(&self, item: &Item) -> bool {
        let words = self.q.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&words);
        let task = &item.task;
        (words.is_empty()
            || has(&task.text)
            || has(&task.note)
            || has(&task.heading)
            || task.meta.tags.iter().any(|t| has(t)))
            && (self.section.is_empty() || item.section() == self.section)
            && match self.date.as_str() {
                "with" => task.meta.due.is_some(),
                "without" => task.meta.due.is_none(),
                _ => true,
            }
    }
}

fn count(number: usize, one: &str) -> String {
    format!("{number} {one}{}", if number == 1 { "" } else { "s" })
}

pub async fn page(State(app): State<Arc<App>>, Query(find): Query<Find>) -> Result<Html, Failure> {
    let mut query = Vec::new();
    for (name, value) in [
        ("q", &find.q),
        ("section", &find.section),
        ("date", &find.date),
    ] {
        if !value.is_empty() {
            query.push(format!("{name}={}", segment(value)));
        }
    }
    let path = if query.is_empty() {
        "/vault".to_owned()
    } else {
        format!("/vault?{}", query.join("&"))
    };
    let view = View::load(&app, path)?;
    let status = app.desktop.as_ref().map(|desktop| desktop.notes.status());
    let vaults = app.store().vaults()?;
    let open: Vec<&Item> = view.vault.iter().filter(|i| i.open()).collect();
    let mut sections: Vec<String> = open.iter().map(|i| i.section()).collect();
    sections.sort_by_key(|s| s.to_lowercase());
    sections.dedup();
    let shown: Vec<&Item> = open.iter().copied().filter(|i| find.takes(i)).collect();
    let mut notes: Vec<&str> = open.iter().map(|i| i.task.note.as_str()).collect();
    notes.dedup();
    let done: Vec<&Item> = view
        .vault
        .iter()
        .filter(|i| !i.open() && find.takes(i))
        .filter(|i| {
            i.task
                .done_at
                .is_some_and(|at| date_in(&view.zone, at) == view.today)
        })
        .collect();
    // One group for each note and heading, in the note's order.
    let mut groups: Vec<Vec<&Item>> = Vec::new();
    for &item in &shown {
        match groups.last_mut() {
            Some(group)
                if group[0].task.note == item.task.note
                    && group[0].task.heading == item.task.heading =>
            {
                group.push(item);
            }
            _ => groups.push(vec![item]),
        }
    }
    // By the vault each task is in: another PC's vault may well take changes.
    let off = open.iter().filter(|i| !i.writing).count();
    // Names are known only on the PC that has the vault.
    let unread: &[(String, String)] = status.as_ref().map_or(&[], |s| &s.unread);
    let unread_total: usize = match &status {
        Some(_) => unread.len(),
        None => vaults.values().map(|v| v.unread).sum(),
    };
    let main = html! {
        div.top {
            h1 { "Vault" }
            @if !open.is_empty() {
                span.muted { (count(open.len(), "open task")) " in " (count(notes.len(), "note")) "." }
            }
        }
        @if let Some(problem) = status.as_ref().and_then(|s| s.problem.as_ref()) {
            p.message.bad role="alert" { (problem) }
        }
        @if off > 0 {
            p.message role="status" {
                @if off == open.len() {
                    "Changing notes is off, so nothing is written to the vault. "
                } @else {
                    "Changing notes is off for the greyed tasks, so nothing is written to their notes. "
                }
                @if status.is_some() { "Switch it on under " a href="/settings" { "Settings" } "." }
                @else { "It is switched on under Settings in the app on the PC." }
            }
        }
        @if unread_total > 0 {
            details.group {
                summary { (count(unread_total, "note")) " could not be read" }
                @if unread.is_empty() {
                    p.muted { "The app on the PC lists them." }
                } @else {
                    ul.panel {
                        @for (path, why) in unread {
                            li.row { div.body { div.title { (path) } div.meta { span { (why) } } } }
                        }
                    }
                }
            }
        }

        @if !open.is_empty() {
            form.filters.find method="get" action="/vault" {
                input type="search" name="q" value=(find.q) aria-label="Search vault tasks" placeholder="Search tasks";
                select name="section" aria-label="Section" {
                    option value="" { "All sections" }
                    @for section in &sections {
                        option value=(section) selected[find.section == *section] { (section) }
                    }
                }
                select name="date" aria-label="Date" {
                    @for (value, words) in [("", "With or without a date"), ("with", "With a date"), ("without", "No date")] {
                        option value=(value) selected[find.date == value] { (words) }
                    }
                }
                button.quiet { "Show" }
            }
        }
        @for group in &groups {
            h2 {
                (group[0].note_name())
                span {
                    (group[0].section())
                    @if !group[0].task.heading.is_empty() { ", " (group[0].task.heading) }
                }
            }
            ul.panel { @for item in group { (row(&view, item, false)) } }
        }
        @if open.is_empty() {
            p.empty {
                @match &status {
                    Some(status) if status.folder.is_none() => {
                        "Open tasks from your Obsidian vault show up here. Choose the vault folder under "
                        a href="/settings" { "Settings" } "."
                    }
                    Some(_) => { "No open tasks in the notes that are read." }
                    None if vaults.is_empty() => {
                        "Open tasks from your Obsidian vault show up here. Connect the Windows app to this server and choose the vault folder under Settings there."
                    }
                    None => { "No open tasks in the vault." }
                }
            }
        } @else if shown.is_empty() {
            p.empty { "No task matches. " a href="/vault" { "Show all" } "." }
        }
        @if !done.is_empty() {
            details.group {
                summary { "Done today " span.muted { (done.len()) } }
                ul.panel { @for item in &done { (row(&view, item, true)) } }
            }
        }
    };
    Ok(shell(&view, "Vault", main))
}

#[derive(Deserialize)]
pub struct Back {
    back: Option<String>,
}

pub async fn task_page(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(query): Query<Back>,
) -> Result<Response, Failure> {
    let view = View::load(&app, "")?;
    let Some(task) = app.store().vault_task(&id)? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let back = local_path(query.back.as_deref()).to_owned();
    let meta = &task.meta;
    let main = html! {
        div.top { h1 { "Vault task" } }
        div.panel.fields {
            div { div.muted { "Task" } div.was { (task.text) } }
            div {
                div.muted { "Note" }
                div.was { (task.note) @if !task.heading.is_empty() { ", " (task.heading) } }
            }
        }
        p.hint { "These four stay in ToDo-Hub. The note is not changed." }
        form.panel.fields method="post" action={ "/vault/" (task.id) } {
            input type="hidden" name="back" value=(back);
            label { span { "Date" } input type="date" name="date" value=[meta.due.map(|d| d.to_string())]; }
            label {
                span { "Priority" }
                select name="priority" {
                    @for priority in Priority::ALL {
                        option value=(priority.number()) selected[meta.priority == priority] {
                            @if priority == Priority::None { "None" } @else { (priority.word()) }
                        }
                    }
                }
            }
            label { span { "Tags" } input name="tags" value=(meta.tags.join(", ")); }
            label.check { input type="checkbox" name="starred" value="1" checked[meta.starred]; "Starred: show on Today" }
            div.buttons { button { "Save" } a.button.quiet href=(back) { "Cancel" } }
        }
    };
    Ok(shell(&view, "Vault task", main).into_response())
}

#[derive(Deserialize)]
pub struct MetaForm {
    date: String,
    priority: String,
    tags: String,
    starred: Option<String>,
    back: Option<String>,
}

pub async fn edit(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<MetaForm>,
) -> Result<Response, Failure> {
    let meta = VaultMeta {
        due: form
            .date
            .parse::<Date>()
            .ok()
            .filter(|date| date.year() >= 1900),
        priority: Priority::from_number(form.priority.parse().unwrap_or_default()),
        tags: tags(form.tags.split([',', ' ']).map(str::to_owned)),
        starred: form.starred.is_some(),
    };
    app.store().set_vault_meta(&id, &meta)?;
    Ok(Redirect::to(local_path(form.back.as_deref())).into_response())
}

#[derive(Deserialize)]
pub struct DoneForm {
    done: String,
    back: Option<String>,
}

/// Whether the task's PC may change notes; asking is refused otherwise.
fn writable(app: &App, id: &str) -> anyhow::Result<bool> {
    let store = app.store();
    let vaults = store.vaults()?;
    Ok(store
        .vault_task(id)?
        .is_some_and(|task| vaults.get(&task.vault).is_some_and(|v| v.writing)))
}

pub async fn set_done(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<DoneForm>,
) -> Result<Response, Failure> {
    if form.done != "1" {
        app.store().cancel_vault_tick(&id)?;
    } else if writable(&app, &id)? {
        let store = app.store();
        let day = today(&crate::time_zone(&store)?);
        store.ask_vault(&id, Asked::Tick, "", day)?;
    } else {
        return Ok((StatusCode::CONFLICT, "Writing to the vault is off.").into_response());
    }
    app.came_from(form.back.as_deref());
    if headers.contains_key("x-aon-request") {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(Redirect::to(local_path(form.back.as_deref())).into_response())
}

#[derive(Deserialize)]
pub struct NoteForm {
    words: String,
    back: Option<String>,
}

pub async fn add_note(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<NoteForm>,
) -> Result<Response, Failure> {
    // One line: the PC cleans it again before writing.
    let one_line: String = form
        .words
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words = cut(&one_line, WORDS_LIMIT);
    if !words.is_empty() && writable(&app, &id)? {
        let store = app.store();
        let day = today(&crate::time_zone(&store)?);
        store.ask_vault(&id, Asked::Note, &words, day)?;
    }
    Ok(Redirect::to(local_path(form.back.as_deref())).into_response())
}

pub async fn dismiss(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<Back>,
) -> Result<Response, Failure> {
    app.store().dismiss_vault(&id)?;
    Ok(Redirect::to(local_path(form.back.as_deref())).into_response())
}

/// In the app: the vault's settings.
pub fn settings_part(app: &App) -> Html {
    let Some(desktop) = &app.desktop else {
        return html! {};
    };
    let status = desktop.notes.status();
    html! {
        h2 { "Vault" }
        div.panel.fields {
            div {
                div.muted { "Vault folder" }
                @match &status.folder {
                    Some(folder) => { div.was { (folder) } }
                    None => { div { "None. ToDo-Hub reads a vault only after you choose its folder." } }
                }
            }
            @if let Some(problem) = &status.problem { p.message.bad { (problem) } }
            @else if status.folder.is_some() {
                div.muted {
                    (count(status.notes, "note")) " read"
                    @if !status.unread.is_empty() { ", " (status.unread.len()) " could not be read" }
                    "."
                }
            }
            div.buttons {
                form method="post" action="/settings/vault/folder" { button.quiet { "Choose folder" } }
                @if status.folder.is_some() {
                    form method="post" action="/settings/vault/forget"
                        data-confirm="Stop reading the vault? Its tasks leave ToDo-Hub; the notes stay as they are." {
                        button.quiet.danger { "Stop reading" }
                    }
                }
            }
        }
        form.panel.fields.after method="post" action="/settings/vault" {
            label.check {
                input type="checkbox" name="writing" value="1" checked[status.writing];
                "Allow changes to notes: tick a task, or add a line under it. Off: ToDo-Hub only reads."
            }
            label {
                span { "Only these folders, one per line. Empty: the whole vault." }
                textarea name="include" rows="3" { (status.include) }
            }
            label {
                span { "Never these folders, one per line" }
                textarea name="exclude" rows="5" { (status.exclude) }
            }
            div.buttons { button { "Save" } }
        }
    }
}

pub async fn choose_folder(
    State(app): State<Arc<App>>,
    Extension(session): Extension<Session>,
) -> Result<Response, Failure> {
    let Some(notes) = app.desktop.as_ref().map(|desktop| desktop.notes.clone()) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    match tokio::task::spawn_blocking(move || notes.choose_folder()).await? {
        Ok(()) => Ok(Redirect::to("/settings").into_response()),
        Err(problem) => {
            let page = pages::settings(&app, &session.user, Notice::Text(&problem))?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
        }
    }
}

#[derive(Deserialize)]
pub struct VaultForm {
    include: String,
    exclude: String,
    writing: Option<String>,
}

pub async fn save_settings(
    State(app): State<Arc<App>>,
    Form(form): Form<VaultForm>,
) -> Result<Response, Failure> {
    if let Some(desktop) = &app.desktop {
        let lines = |text: &str| cut(&text.replace("\r\n", "\n"), 20_000);
        desktop
            .notes
            .save(
                &lines(&form.include),
                &lines(&form.exclude),
                form.writing.is_some(),
            )
            .map_err(anyhow::Error::msg)?;
    }
    Ok(Redirect::to("/settings").into_response())
}

pub async fn forget(State(app): State<Arc<App>>) -> Result<Response, Failure> {
    if let Some(desktop) = &app.desktop {
        desktop.notes.forget().map_err(anyhow::Error::msg)?;
    }
    Ok(Redirect::to("/settings").into_response())
}
