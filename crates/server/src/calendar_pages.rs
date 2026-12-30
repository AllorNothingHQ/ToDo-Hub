//! The Calendar and Accounts screens, and appointment rows on the other screens.

use std::sync::Arc;

use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::{Date, date};
use jiff::{Span, ToSpan};
use maud::{Html, html};
use serde::Deserialize;
use todo_hub_core::{long_day_words, short_day_words};
use todo_hub_store::{CALENDAR_COLORS, CalendarAccount, CalendarInfo, Task};

use crate::actions::local_path;
use crate::calendars::{Appointment, appointments, load};
use crate::google::State as SignInState;
use crate::notes::Item;
use crate::pages::{View, moment, shell};
use crate::{App, Failure};

const COLORS: [&str; CALENDAR_COLORS as usize] =
    ["Blue", "Green", "Violet", "Orange", "Teal", "Pink"];
/// Items in one day of the month, at most.
const CELL: usize = 3;
/// Days the agenda lists.
const AGENDA_DAYS: i32 = 30;

/// The time of an appointment as one of its days has it.
fn time_on(a: &Appointment, day: Date) -> String {
    let clock = |t: jiff::civil::Time| t.strftime("%H:%M").to_string();
    let what = &a.what;
    match (what.start, what.end) {
        (Some(start), Some(end)) if what.first == what.last => {
            format!("{}–{}", clock(start), clock(end))
        }
        (Some(start), _) if day == what.first => clock(start),
        (Some(_), Some(end)) if day == what.last => format!("until {}", clock(end)),
        _ => "All day".to_owned(),
    }
}

fn covers(a: &Appointment, day: Date) -> bool {
    a.what.first <= day && day <= a.what.last
}

/// The class that gives an appointment its bar.
fn color(a: &Appointment) -> String {
    if a.mail.is_some() {
        "cal-mail".to_owned()
    } else {
        format!("cal-{}", a.color)
    }
}

/// Where a link leads, so that it can be seen before it is opened.
pub fn host(link: &str) -> String {
    link.split_once("//")
        .map_or(link, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .and_then(|authority| authority.rsplit('@').next())
        .unwrap_or_default()
        .to_owned()
}

/// One appointment in a list: its time where a to-do has its tick box.
pub fn row(a: &Appointment, day: Date) -> Html {
    html! {
        li.row.appointment {
            span class={ "when " (color(a)) } { (time_on(a, day)) }
            div.body {
                div.title { @if a.what.title.is_empty() { "(No title)" } @else { (a.what.title) } }
                div.meta {
                    @if !a.what.place.is_empty() { span { (a.what.place) } }
                    span { (a.calendar) }
                    @if let Some(from) = &a.mail { span { (from) } }
                    @if let Some(link) = &a.what.link {
                        a href=(link) rel="noreferrer noopener" { "Open link (" (host(link)) ")" }
                    }
                }
            }
        }
    }
}

/// The appointments of one day, as a panel.
pub fn day_panel(found: &[Appointment], day: Date) -> Html {
    html! {
        @if found.iter().any(|a| covers(a, day)) {
            ul.panel {
                @for a in found.iter().filter(|a| covers(a, day)) { (row(a, day)) }
            }
        }
    }
}

pub fn count_on(found: &[Appointment], day: Date) -> usize {
    found.iter().filter(|a| covers(a, day)).count()
}

/// What one day of the calendar holds.
struct Day<'a> {
    day: Date,
    appointments: Vec<&'a Appointment>,
    tasks: Vec<&'a Task>,
    vault: Vec<&'a Item>,
}

impl Day<'_> {
    fn len(&self) -> usize {
        self.appointments.len() + self.tasks.len() + self.vault.len()
    }
}

fn days<'a>(view: &'a View, found: &'a [Appointment], from: Date, to: Date) -> Vec<Day<'a>> {
    let mut all = Vec::new();
    let mut day = from;
    while day <= to {
        all.push(Day {
            day,
            appointments: found.iter().filter(|a| covers(a, day)).collect(),
            tasks: view
                .open
                .iter()
                .filter(|t| t.data.due_date == Some(day))
                .collect(),
            vault: view
                .vault
                .iter()
                .filter(|i| i.open() && i.task.meta.due == Some(day))
                .collect(),
        });
        let Ok(next) = day.tomorrow() else { break };
        day = next;
    }
    all
}

/// The items of a day as short lines, at most `limit`.
fn lines(view: &View, day: &Day<'_>, limit: usize) -> Html {
    html! {
        @for a in day.appointments.iter().take(limit) {
            span class={ "item event " (color(a)) } {
                @if let Some(start) = a.what.start.filter(|_| day.day == a.what.first) {
                    b { (start.strftime("%H:%M").to_string()) } " "
                }
                (a.what.title)
            }
        }
        @let left = limit.saturating_sub(day.appointments.len());
        @for t in day.tasks.iter().take(left) {
            a.item.todo href={ "/tasks/" (t.id) "?back=" (crate::pages::segment(&view.path)) } { (t.data.title) }
        }
        @let left = left.saturating_sub(day.tasks.len());
        @for i in day.vault.iter().take(left) {
            a.item.todo href={ "/vault/" (i.task.id) } { (i.task.text) }
        }
    }
}

/// A day's items as full rows.
fn full(view: &View, day: &Day<'_>) -> Html {
    html! {
        @if day.len() == 0 {
            p.muted { "Nothing on this day." }
        } @else {
            ul.panel {
                @for a in &day.appointments { (row(a, day.day)) }
                @for t in &day.tasks { (crate::pages::task_row(view, t, true)) }
                @for i in &day.vault { (crate::notes::row(view, i, true)) }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Month,
    Week,
    Agenda,
}

impl Shape {
    fn word(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Week => "week",
            Self::Agenda => "agenda",
        }
    }

    fn step(self) -> Span {
        match self {
            Self::Month => 1.month(),
            Self::Week => 1.week(),
            Self::Agenda => AGENDA_DAYS.days(),
        }
    }
}

#[derive(Deserialize)]
pub struct CalendarQuery {
    view: Option<String>,
    date: Option<String>,
}

fn monday(day: Date) -> Date {
    day.saturating_sub(i64::from(day.weekday().to_monday_zero_offset()).days())
}

fn month_grid(view: &View, days: &[Day<'_>], chosen: Date) -> Html {
    html! {
        table.month {
            thead { tr { @for name in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] { th { (name) } } } }
            tbody {
                @for week in days.chunks(7) {
                    tr {
                        @for day in week {
                            td.other[day.day.month() != chosen.month()]
                                .today[day.day == view.today]
                                .chosen[day.day == chosen] {
                                a.number href={ "/calendar?view=month&date=" (day.day) }
                                    aria-label={ (long_day_words(day.day)) ", " (day.len()) " items" }
                                    aria-current=[(day.day == view.today).then_some("date")] {
                                    (day.day.day())
                                }
                                div.items {
                                    (lines(view, day, CELL))
                                    @if day.len() > CELL {
                                        a.more href={ "/calendar?view=month&date=" (day.day) } { (day.len() - CELL) " more" }
                                    }
                                }
                                div.dots aria-hidden="true" {
                                    @for a in day.appointments.iter().take(CELL) { i class={ "dot " (color(a)) } {} }
                                    @if !day.tasks.is_empty() || !day.vault.is_empty() { i.dot.todo {} }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub async fn calendar_page(
    State(app): State<Arc<App>>,
    Query(query): Query<CalendarQuery>,
) -> Result<Html, Failure> {
    let shape = match query.view.as_deref() {
        Some("week") => Shape::Week,
        Some("agenda") => Shape::Agenda,
        _ => Shape::Month,
    };
    let mut view = View::load(&app, "/calendar")?;
    let chosen = query
        .date
        .and_then(|text| text.parse::<Date>().ok())
        .filter(|d| (1900..=2200).contains(&d.year()))
        .unwrap_or(view.today);
    // Forms and links come back to this very page.
    view.path = format!("/calendar?view={}&date={chosen}", shape.word());

    let (from, to) = match shape {
        Shape::Month => {
            let first = chosen.first_of_month();
            let last = chosen.last_of_month();
            let end = monday(last).saturating_add(6.days());
            (monday(first), end)
        }
        Shape::Week => (monday(chosen), monday(chosen).saturating_add(6.days())),
        Shape::Agenda => (
            chosen,
            chosen.saturating_add(i64::from(AGENDA_DAYS - 1).days()),
        ),
    };
    let kept = load(&app.store())?;
    let found = appointments(&kept, from, to, &view.zone);
    let days = days(&view, &found, from, to);
    let title = match shape {
        Shape::Month => chosen.strftime("%B %Y").to_string(),
        Shape::Week => format!("{} – {}", from.strftime("%-d %B"), to.strftime("%-d %B %Y")),
        Shape::Agenda => format!("From {}", chosen.strftime("%-d %B %Y")),
    };
    let link = |shape: Shape, day: Date| format!("/calendar?view={}&date={day}", shape.word());
    let earlier = chosen.saturating_sub(shape.step());
    let later = chosen.saturating_add(shape.step());
    let main = html! {
        div.top {
            h1 { (title) }
            nav.steps aria-label="Move" {
                a.button.quiet href=(link(shape, earlier)) aria-label="Earlier" { "‹" }
                a.button.quiet href=(link(shape, view.today)) { "Today" }
                a.button.quiet href=(link(shape, later)) aria-label="Later" { "›" }
            }
            nav.switch aria-label="View" {
                @for (other, words) in [(Shape::Month, "Month"), (Shape::Week, "Week"), (Shape::Agenda, "Agenda")] {
                    a href=(link(other, chosen)) class=[(other == shape).then_some("on")]
                        aria-current=[(other == shape).then_some("page")] { (words) }
                }
            }
        }
        @match shape {
            Shape::Month => {
                (month_grid(&view, &days, chosen))
                @if let Some(day) = days.iter().find(|d| d.day == chosen) {
                    section.chosen-day {
                        h2 { (long_day_words(chosen)) @if chosen == view.today { " " span { "today" } } }
                        (full(&view, day))
                    }
                }
            },
            Shape::Week => {
                div.week {
                    @for day in &days {
                        section.today[day.day == view.today] {
                            h2 { (day.day.strftime("%a %-d").to_string())
                                @if day.day == view.today { " " span { "today" } } }
                            (full(&view, day))
                        }
                    }
                }
            },
            Shape::Agenda => {
                @for day in days.iter().filter(|d| d.len() > 0) {
                    h2 { (short_day_words(day.day, view.today)) " " span { (day.day.strftime("%-d %B").to_string()) } }
                    (full(&view, day))
                }
                @if days.iter().all(|d| d.len() == 0) {
                    p.empty { "Nothing in these 30 days. Due dates and appointments show up here." }
                }
            },
        }
        @if app.store().calendar_accounts()?.is_empty() && app.store().mail_accounts()?.is_empty() {
            p.hint { "Only due dates show so far. " a href="/accounts" { "Add an account" } " to see appointments." }
        }
    };
    Ok(shell(&view, "Calendar", main))
}

/// The form to add an Apple account, or where to do that instead.
fn apple_part(app: &App, address: &str, open: bool) -> Html {
    if let Some(server) = app.server_address() {
        return html! {
            p.muted { "This computer is connected to a server. Add Apple accounts " a href={ (server) "/accounts" } { "on the server" } "; their appointments come here with sync." }
        };
    }
    html! {
        details.add open[open] {
            summary.button { "Add Apple account" }
            form.panel.fields method="post" action="/accounts" {
                p.muted {
                    "ToDo-Hub needs an app-specific password, not your Apple password. "
                    "Sign in at account.apple.com, open Sign-In and Security, then App-Specific Passwords, "
                    "and make one called ToDo-Hub. Copy it here. "
                    "Changing your Apple password cancels it."
                }
                label { span { "Apple Account email" } input type="email" name="address" value=(address) required maxlength="254" autocomplete="off"; }
                label { span { "App-specific password" } input type="password" name="password" required maxlength="200" autocomplete="off" placeholder="xxxx-xxxx-xxxx-xxxx"; }
                div.buttons { button { "Connect" } }
            }
        }
    }
}

/// How to make the Google app registration ToDo-Hub signs in with.
fn google_guide() -> Html {
    html! {
        p.muted {
            "Google needs your own free app registration. Do this once; the same one works for all your Google accounts."
        }
        ol.guide {
            li { "Open " a href="https://console.cloud.google.com/" rel="noreferrer noopener" { "console.cloud.google.com" } " and make a project, for example ToDo-Hub." }
            li { "Under APIs & Services, enable the Google Calendar API." }
            li { "Open Google Auth Platform. Under Branding, give the app a name and your email address. Under Audience, choose External." }
            li { "Still under Audience, choose Publish app, so that it is In production. In Testing, your access ends after 7 days." }
            li { "Under Clients, create a client of the type Desktop app. Copy its client ID and client secret right away." }
            li { "When you sign in, Google says it has not verified the app. It is your own: choose Advanced, then go on to it, and leave both calendar boxes ticked." }
        }
    }
}

/// Signing in at Google, which only the Windows app does.
fn google_part(app: &App, open: bool) -> anyhow::Result<Html> {
    if app.desktop.is_none() {
        return Ok(html! {
            p.muted {
                "Google calendars need the ToDo-Hub Windows app: Google allows its sign-in only on the computer you use. "
                "Connect the app to this server under Settings, then add the account under Accounts in the app."
            }
        });
    }
    let server = app.server_address();
    let saved = app.saved_client()?;
    Ok(app.sign_in_state(|state| {
        let form = |error: Option<&str>| {
            html! {
                @if let Some(error) = error { p.message.bad role="alert" { (error) } }
                details.add open[open || error.is_some()] {
                    summary.button { "Add Google account" }
                    form.panel.fields method="post" action="/accounts/google" {
                        (google_guide())
                        label { span { "Client ID" } input type="text" name="client_id" value=[saved.as_deref()] required maxlength="512" autocomplete="off" spellcheck="false"; }
                        label {
                            span { "Client secret" }
                            input type="password" name="client_secret" required[saved.is_none()] maxlength="512" autocomplete="off"
                                placeholder=[saved.is_some().then_some("Saved. Leave empty to use it again.")];
                        }
                        p.muted {
                            "The sign-in opens in your browser and asks only to read your calendar list and events."
                            @if server.is_some() { " The access then goes to your server, which reads the calendars." }
                        }
                        div.buttons { button { "Sign in with Google" } }
                    }
                }
            }
        };
        let done = |words: &str| {
            html! {
                form method="post" action="/accounts/google/cancel" { button.quiet { (words) } }
            }
        };
        match state {
            SignInState::Idle => form(None),
            SignInState::Failed(error) => form(Some(error)),
            SignInState::Waiting(running) => html! {
                div.panel.fields {
                    p.message { "Finish the sign-in in your browser. It waits 5 minutes." }
                    p.muted { "No browser window? " a href=(running.url) rel="noreferrer noopener" { "Open the Google sign-in" } "." }
                    (done("Cancel"))
                }
            },
            SignInState::Sent { address, code } => html! {
                div.panel.fields {
                    p { "The sign-in for " b { (address) } " went to your server. Open "
                        @if let Some(server) = &server { a href={ (server) "/accounts" } { "Accounts on the server" } }
                        @else { "Accounts on the server" }
                        " and type this code there within 10 minutes:" }
                    p.code { (code) }
                    (done("Done"))
                }
            },
        }
    }))
}

/// Accounts a connected PC sent, which wait for the code the PC shows.
fn waiting_part(app: &App) -> Html {
    html! {
        @for waiting in app.waiting_accounts() {
            div.panel.fields {
                p { "A connected PC wants to add a Google account to this server. The PC calls it " b { (waiting.address) } "." }
                form.fields method="post" action={ "/accounts/pending/" (waiting.id) } {
                    label { span { "Code the Windows app shows" } input type="text" name="code" required maxlength="20" autocomplete="off" spellcheck="false" placeholder="XXXX-XXXX-XXXX"; }
                    div.buttons { button { "Add account" } }
                }
                form method="post" action={ "/accounts/pending/" (waiting.id) "/refuse" }
                    data-confirm="Refuse this account? Nothing of it is kept." {
                    button.quiet.danger { "Refuse" }
                }
            }
        }
    }
}

fn account_part(
    view: &View,
    reading: bool,
    email: Html,
    account: &CalendarAccount,
    calendars: &[CalendarInfo],
    connected: bool,
) -> Html {
    let google = account.source == "google";
    let question = if google {
        "Remove this account? Its sign-in and appointments are deleted here and on connected PCs. \
         Google still lists ToDo-Hub's access under your Google account; end it there if you want to."
    } else {
        "Remove this account? Its password and appointments are deleted here. Nothing changes at Apple."
    };
    html! {
        div.panel.account {
            div.head {
                div.body {
                    div.title { b { (account.address) } }
                    div.meta {
                        span { @if google { "Google" } @else { "Apple" } }
                        @if account.server { span { "Fetched by the server" } }
                        @else if connected { span { "Fetched by this computer" } }
                        @if reading {
                            span { "Reading the calendars now. A large one takes a while." }
                        } @else if let Some(at) = account.fetched_at {
                            span { "Fetched " (moment(&view.zone, at, view.today)) }
                        }
                    }
                }
                @if account.server {
                    span.muted { "Remove it on the server." }
                } @else {
                    form method="post" action={ "/accounts/" (account.id) "/remove" }
                        data-confirm=(question) {
                        button.quiet.danger aria-label={ "Remove " (account.address) } { "Remove" }
                    }
                }
            }
            @if !account.problem.is_empty() { p.message.bad { (account.problem) } }
            @if google && !account.server {
                p.muted { "Removing keeps ToDo-Hub's access listed at Google. "
                    a href="https://myaccount.google.com/permissions" rel="noreferrer noopener" { "Your Google account's connections" } "." }
            }
            (email)
            ul {
                @for calendar in calendars.iter().filter(|c| c.account_id == account.id) {
                    li {
                        form.choice method="post" action={ "/calendars/" (calendar.id) } {
                            label.show {
                                input type="checkbox" name="shown" value="1" checked[calendar.shown];
                                i class={ "dot cal-" (calendar.color) } aria-hidden="true" {}
                                span { (calendar.name) }
                            }
                            select name="color" aria-label={ "Color of " (calendar.name) } {
                                @for (number, words) in (1..).zip(COLORS) {
                                    option value=(number) selected[calendar.color == number] { (words) }
                                }
                            }
                            noscript { button.quiet { "Save" } }
                        }
                    }
                }
            }
        }
    }
}

pub fn accounts(app: &App, error: Option<&str>, address: &str) -> anyhow::Result<Html> {
    let view = View::load(app, "/accounts")?;
    let (accounts, calendars) = {
        let store = app.store();
        (store.calendar_accounts()?, store.calendars()?)
    };
    let connected = app.server_address().is_some();
    let google = google_part(app, false)?;
    let mailboxes = app.store().mail_accounts()?;
    let paired = |m: &todo_hub_store::MailAccount| {
        accounts
            .iter()
            .any(|a| a.source == m.source && a.address.eq_ignore_ascii_case(&m.address))
    };
    let main = html! {
        div.top {
            h1 { "Accounts" }
            @if !accounts.is_empty() || !mailboxes.is_empty() {
                form.push method="post" action="/calendars/refresh" {
                    input type="hidden" name="back" value="/accounts";
                    button.quiet { "Fetch now" }
                }
            }
        }
        p.muted { "ToDo-Hub only reads your calendars and email. It never changes, sends or deletes anything there." }
        @if let Some(error) = error { p.message.bad role="alert" { (error) } }
        (waiting_part(app))
        @for account in &accounts {
            (account_part(
                &view,
                app.fetching.reads(&account.id),
                crate::mail_pages::of_calendar_account(&view, app, account, &mailboxes),
                account,
                &calendars,
                connected,
            ))
        }
        @for mailbox in mailboxes.iter().filter(|m| !paired(m)) {
            (crate::mail_pages::mailbox_panel(&view, app, mailbox))
        }
        @if accounts.is_empty() && mailboxes.is_empty() { p.empty { "No account yet. Linked calendars and mailboxes show their appointments on Today, Upcoming and Calendar." } }
        (apple_part(app, address, error.is_some() && !address.is_empty()))
        (google)
        (crate::mail_pages::add_part(app))
    };
    Ok(shell(&view, "Accounts", main))
}

pub async fn accounts_page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    Ok(accounts(&app, None, "")?)
}

#[derive(Deserialize)]
pub struct AccountForm {
    address: String,
    password: String,
}

pub async fn add_account(
    State(app): State<Arc<App>>,
    Form(form): Form<AccountForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    let address = form.address.clone();
    let answer =
        tokio::task::spawn_blocking(move || worker.add_apple_account(&address, &form.password))
            .await?;
    Ok(match answer {
        Ok(()) => Redirect::to("/accounts").into_response(),
        Err(problem) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            accounts(&app, Some(&problem), form.address.trim())?,
        )
            .into_response(),
    })
}

pub async fn remove_account(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    app.store().remove_calendar_account(&id)?;
    tracing::info!("a calendar account was removed");
    Ok(Redirect::to("/accounts").into_response())
}

#[derive(Deserialize)]
pub struct GoogleForm {
    client_id: String,
    #[serde(default)]
    client_secret: String,
}

pub async fn sign_in_google(
    State(app): State<Arc<App>>,
    Form(form): Form<GoogleForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    let answer = tokio::task::spawn_blocking(move || {
        worker.start_google_sign_in(&form.client_id, &form.client_secret)
    })
    .await?;
    Ok(answered(&app, answer)?)
}

pub async fn cancel_google(State(app): State<Arc<App>>) -> Redirect {
    app.cancel_google_sign_in();
    Redirect::to("/accounts")
}

#[derive(Deserialize)]
pub struct CodeForm {
    code: String,
}

pub async fn take_pending(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<CodeForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    let answer = tokio::task::spawn_blocking(move || worker.take_waiting(&id, &form.code)).await?;
    Ok(answered(&app, answer)?)
}

pub async fn refuse_pending(State(app): State<Arc<App>>, Path(id): Path<String>) -> Redirect {
    app.refuse_waiting(&id);
    Redirect::to("/accounts")
}

fn answered(app: &App, answer: Result<(), String>) -> anyhow::Result<Response> {
    Ok(match answer {
        Ok(()) => Redirect::to("/accounts").into_response(),
        Err(problem) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            accounts(app, Some(&problem), "")?,
        )
            .into_response(),
    })
}

#[derive(Deserialize)]
pub struct ChoiceForm {
    shown: Option<String>,
    color: i64,
}

pub async fn choose(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<ChoiceForm>,
) -> Result<Response, Failure> {
    app.store()
        .set_calendar_choice(&id, form.shown.is_some(), form.color)?;
    Ok(Redirect::to("/accounts").into_response())
}

#[derive(Deserialize)]
pub struct RefreshForm {
    back: Option<String>,
}

pub async fn refresh(
    State(app): State<Arc<App>>,
    Form(form): Form<RefreshForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    tokio::task::spawn_blocking(move || {
        // A connected app also asks its server to look now; the next sync brings the result.
        if let Some(desktop) = &worker.desktop {
            desktop.link.refresh_calendars();
        }
        worker.fetch_calendars(true)
    })
    .await??;
    Ok(Redirect::to(local_path(form.back.as_deref())).into_response())
}

/// The first and last day Upcoming shows appointments of.
pub fn upcoming_window(today: Date) -> (Date, Date) {
    let first = today.tomorrow().unwrap_or(date(2200, 1, 1));
    (first, today.saturating_add(60.days()))
}
