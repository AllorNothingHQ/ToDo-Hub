//! The desktop widget's page and its settings. Only the Windows app has them. The rows are the
//! ones the other screens use, so the same rules hold for a tick.

use std::sync::Arc;

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan};
use maud::{Html, html};
use serde::Deserialize;
use todo_hub_core::agenda::groups;
use todo_hub_core::place::Place;
use todo_hub_core::short_day_words;
use todo_hub_store::Task;

use crate::actions::local_path;
use crate::calendars::{Appointment, appointments, load};
use crate::notes::{self, Item};
use crate::pages::{View, document, task_row};
use crate::{App, Failure, calendar_pages};

const SHOWN: &str = "widget_shown";
const PINNED: &str = "widget_pinned";
const PLACE: &str = "widget_place";
/// Rows the widget lists, at most.
const MAX_ROWS: usize = 200;

/// How the widget is set on this computer.
#[derive(Debug, Clone, Copy)]
pub struct Widget {
    /// Whether the account has its password: until then there is nothing to show.
    pub claimed: bool,
    pub shown: bool,
    /// Kept above other windows.
    pub pinned: bool,
    pub place: Option<Place>,
}

impl App {
    pub fn widget(&self) -> anyhow::Result<Widget> {
        let store = self.store();
        Ok(Widget {
            claimed: store.unclaimed_user(&self.auth_username)?.is_none(),
            shown: store.setting(SHOWN)?.is_none_or(|v| v == "1"),
            pinned: store.setting(PINNED)?.is_some_and(|v| v == "1"),
            place: store.setting(PLACE)?.and_then(|v| Place::parse(&v)),
        })
    }

    pub fn set_widget_shown(&self, shown: bool) -> anyhow::Result<()> {
        Ok(self.store().set_setting(SHOWN, flag(shown))?)
    }

    pub fn set_widget_pinned(&self, pinned: bool) -> anyhow::Result<()> {
        Ok(self.store().set_setting(PINNED, flag(pinned))?)
    }

    pub fn set_widget_place(&self, place: Place) -> anyhow::Result<()> {
        Ok(self.store().set_setting(PLACE, &place.code())?)
    }

    /// Ticks a to-do, from a notification's button.
    pub fn finish_task(&self, id: &str) -> anyhow::Result<()> {
        let store = self.store();
        let day = crate::today(&crate::time_zone(&store)?);
        store.set_done(id, true, day)?;
        self.came_from(Some("/widget"));
        Ok(())
    }

    /// The look the person chose: "light", "dark" or empty for the system's.
    pub fn theme(&self) -> anyhow::Result<String> {
        Ok(self.store().setting("theme")?.unwrap_or_default())
    }

    /// Whether the reminders can be worked out: after `woke`, the server has been heard from, or
    /// there is none, or it was waited for long enough.
    pub fn ready_to_remind(&self, now: Timestamp, woke: Timestamp) -> bool {
        let status = self.desktop.as_ref().map(|desktop| desktop.link.status());
        let status = status.unwrap_or_default();
        let last = status
            .last_sync
            .and_then(|at| Timestamp::from_millisecond(at).ok());
        todo_hub_core::remind::ready(now, woke, status.server.is_some(), last)
    }
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

enum Row<'a> {
    Todo(&'a Task),
    Vault(&'a Item),
    Event(&'a Appointment),
}

fn rows(view: &View, found: &[Appointment]) -> Html {
    let today = view.today;
    let last = today.saturating_add(2.days());
    let mut items: Vec<(Date, Option<jiff::civil::Time>, Row<'_>)> = Vec::new();
    for task in &view.open {
        if let Some(day) = task.data.due_date {
            items.push((day, task.data.due_time, Row::Todo(task)));
        }
    }
    for item in view.vault.iter().filter(|i| i.open()) {
        if let Some(day) = item.task.meta.due {
            items.push((day, None, Row::Vault(item)));
        }
    }
    for event in found {
        let mut day = event.what.first.max(today);
        while day <= event.what.last.min(last) {
            let start = event.what.start.filter(|_| day == event.what.first);
            items.push((day, start, Row::Event(event)));
            let Ok(next) = day.tomorrow() else { break };
            day = next;
        }
    }
    let found = groups(today, items);
    let list = |items: &[Row<'_>], day: Date| {
        html! {
            ul {
                @for row in items.iter().take(MAX_ROWS) {
                    @match row {
                        Row::Todo(task) => (task_row(view, task, true)),
                        Row::Vault(item) => (notes::row(view, item, true)),
                        Row::Event(event) => (calendar_pages::row(event, day)),
                    }
                }
                @if items.len() > MAX_ROWS {
                    li.none { (items.len() - MAX_ROWS) " more in ToDo-Hub" }
                }
            }
        }
    };
    html! {
        @if !found.overdue.is_empty() {
            h2.late { "Overdue " span { (found.overdue.len()) } }
            (list(&found.overdue, today))
        }
        @for (day, items) in &found.days {
            h2 { (short_day_words(*day, today)) }
            @if items.is_empty() {
                p.none { "Nothing due" }
            } @else {
                (list(items, *day))
            }
        }
    }
}

fn open_form(path: &str, words: &str) -> Html {
    html! {
        form method="post" action="/widget/open" {
            input type="hidden" name="path" value=(path);
            button.quiet { (words) }
        }
    }
}

pub async fn page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    let widget = app.widget()?;
    if !widget.claimed {
        let body = html! {
            main.widget {
                div #list {
                    p.none { "Open ToDo-Hub and choose your password first." }
                }
                footer { (open_form("/", "Open ToDo-Hub")) }
            }
            script src="/widget.js" defer {}
        };
        return Ok(document("Next 3 days", &app.theme()?, body));
    }
    let view = View::load(&app, "/widget")?;
    let kept = load(&app.store())?;
    let found = appointments(
        &kept,
        view.today,
        view.today.saturating_add(2.days()),
        &view.zone,
    );
    let server = app.server_address().is_some();
    let problem = app
        .desktop
        .as_ref()
        .is_some_and(|desktop| desktop.link.status().problem.is_some());
    let body = html! {
        main.widget {
            header {
                h1 { "Next 3 days" }
                form method="post" action="/widget/pin" {
                    input type="hidden" name="pinned" value=(flag(!widget.pinned));
                    button.quiet aria-pressed=(if widget.pinned { "true" } else { "false" })
                        title="Keep above other windows" { "Pin" }
                }
                (open_form("/", "Open"))
            }
            div #list { (rows(&view, &found)) }
            form.quick method="post" action="/tasks" {
                input name="text" aria-label="New to-do" required maxlength="500" autocomplete="off" placeholder="Add a to-do";
                input type="hidden" name="back" value="/widget";
                input type="hidden" name="today" value="1";
                button { "Add" }
            }
            footer role="status" {
                @if problem {
                    "Server not reachable. Changes are kept and sent later."
                } @else if server {
                    (view.sync.clone().unwrap_or_default())
                }
            }
        }
        script src="/widget.js" defer {}
    };
    Ok(document("Next 3 days", &view.theme, body))
}

#[derive(Deserialize)]
pub struct OpenForm {
    path: String,
}

pub async fn open(State(app): State<Arc<App>>, Form(form): Form<OpenForm>) -> Response {
    if let Some(desktop) = &app.desktop {
        desktop.shell.open(local_path(Some(&form.path)));
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
pub struct PinForm {
    pinned: String,
}

pub async fn pin(
    State(app): State<Arc<App>>,
    Form(form): Form<PinForm>,
) -> Result<Response, Failure> {
    app.set_widget_pinned(form.pinned == "1")?;
    if let Some(desktop) = &app.desktop {
        desktop.shell.apply();
    }
    Ok(Redirect::to("/widget").into_response())
}

pub fn settings_part(app: &App) -> anyhow::Result<Html> {
    let Some(desktop) = &app.desktop else {
        return Ok(html! {});
    };
    let widget = app.widget()?;
    let autostart = desktop.shell.starts_with_windows();
    let check = |name: &str, on: bool, words: &str| {
        html! { label.check { input type="checkbox" name=(name) checked[on]; (words) } }
    };
    Ok(html! {
        h2 { "Windows widget" }
        form.panel.fields method="post" action="/settings/widget" {
            (check("shown", widget.shown, "Show the widget"))
            (check("pinned", widget.pinned, "Keep it above other windows"))
            (check("autostart", autostart, "Start ToDo-Hub with Windows, in the tray"))
            div.buttons { button { "Save" } }
        }
    })
}

#[derive(Deserialize)]
pub struct WidgetForm {
    shown: Option<String>,
    pinned: Option<String>,
    autostart: Option<String>,
}

pub async fn save_settings(
    State(app): State<Arc<App>>,
    Form(form): Form<WidgetForm>,
) -> Result<Response, Failure> {
    app.set_widget_shown(form.shown.is_some())?;
    app.set_widget_pinned(form.pinned.is_some())?;
    if let Some(desktop) = &app.desktop {
        let on = form.autostart.is_some();
        if on != desktop.shell.starts_with_windows()
            && let Err(problem) = desktop.shell.start_with_windows(on)
        {
            tracing::warn!(%problem, "autostart was not changed");
        }
        desktop.shell.apply();
    }
    Ok(Redirect::to("/settings").into_response())
}
