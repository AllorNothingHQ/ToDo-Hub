//! The Review screen, the mail parts of Accounts and Settings. All words from a mail are shown
//! as text.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{ToSpan, Zoned};
use maud::{Html, html};
use serde::Deserialize;
use todo_hub_calendars::occurrences;
use todo_hub_core::long_day_words;
use todo_hub_mail::{Find, Kind, review, shown, still_coming};
use todo_hub_store::{CalendarAccount, MailAccount, MailChoice, Store};

use crate::calendar_pages::{accounts, host};
use crate::mail::{self, DAYS_SETTING, FOLDERS_SETTING, came_by_itself};
use crate::pages::{View, moment, shell};
use crate::{App, Failure};

/// How long "Added automatically" lists an appointment.
const RECENT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// One thing on the Review screen: a find, or finds that say the same.
struct Item {
    ids: Vec<String>,
    find: Find,
    record: todo_hub_calendars::Record,
    /// The title of the appointment this one asks to change.
    replaces: Option<String>,
}

struct When {
    day: Date,
    time: Option<Time>,
    title: String,
    place: String,
    link: Option<String>,
}

/// What a page spends on working out series, however many finds there are.
const EXPAND: Duration = Duration::from_millis(500);

/// The first time a record shows from `today` on. After `until`, a series shows as it was
/// first written rather than being worked out.
fn when(
    record: &todo_hub_calendars::Record,
    today: Date,
    zone: &TimeZone,
    until: Instant,
) -> Option<When> {
    if !record.rules.is_empty() && Instant::now() >= until {
        return record.main.as_ref().map(|main| {
            let (day, time) = match &main.start {
                todo_hub_calendars::When::Day(day) => (*day, None),
                todo_hub_calendars::When::At { local, .. } => (local.date(), Some(local.time())),
            };
            When {
                day,
                time,
                title: main.title.clone(),
                place: main.place.clone(),
                link: main.link.clone(),
            }
        });
    }
    let to = today.saturating_add(600.days());
    occurrences(record, today, to, zone)
        .into_iter()
        .min_by_key(|o| (o.first, o.start))
        .map(|o| When {
            day: o.first,
            time: o.start,
            title: o.title,
            place: o.place,
            link: o.link,
        })
}

/// A cancellation says no date of its own: the one it asks to cancel is shown.
fn cancelled(
    find: &Find,
    target: &todo_hub_calendars::Record,
    today: Date,
    zone: &TimeZone,
    until: Instant,
) -> Option<When> {
    let mut at = when(target, today, zone, until)?;
    // One date of a series.
    match &find.date {
        Some(todo_hub_calendars::When::Day(day)) => (at.day, at.time) = (*day, None),
        Some(todo_hub_calendars::When::At { local, .. }) => {
            (at.day, at.time) = (local.date(), Some(local.time()));
        }
        None => {}
    }
    (at.day >= today).then_some(at)
}

/// The finds that wait, the soonest first. Past ones and invitations that a linked calendar has
/// are left out.
fn waiting(store: &Store, today: Date, zone: &TimeZone) -> anyhow::Result<Vec<(Item, When)>> {
    let kept = mail::finds(store)?;
    let linked = store.calendar_uids()?;
    let until = Instant::now() + EXPAND;
    let mut items: Vec<(Item, When)> = Vec::new();
    for (id, find) in review(&kept.finds, &kept.choices) {
        if find.kind == Kind::Invite && find.target.is_none() && linked.contains(&find.key) {
            continue;
        }
        let target = find.target.as_ref().and_then(|id| kept.finds.get(id));
        let at = match target.filter(|_| find.cancels) {
            Some(target) => cancelled(find, &target.record, today, zone, until),
            None => when(&find.record, today, zone, until),
        };
        let Some(at) = at else {
            continue;
        };
        let same = items.iter_mut().find(|(item, _)| {
            item.find.key == find.key
                && item.record == find.record
                && item.find.cancels == find.cancels
                && item.find.date == find.date
                && item.find.sender == find.sender
        });
        if let Some((item, _)) = same {
            item.ids.push(id.clone());
            continue;
        }
        let replaces = target
            .and_then(Find::instance)
            .map(|instance| instance.title.clone());
        items.push((
            Item {
                ids: vec![id.clone()],
                record: find.record.clone(),
                find: find.clone(),
                replaces,
            },
            at,
        ));
    }
    items.sort_by_key(|(_, at)| (at.day, at.time));
    Ok(items)
}

/// How many finds wait, for the sidebar.
/// Every screen asks, so no series is worked out for it.
pub(crate) fn waiting_count(store: &Store, today: Date) -> anyhow::Result<usize> {
    let kept = mail::finds(store)?;
    let linked = store.calendar_uids()?;
    let mut seen = HashSet::new();
    Ok(review(&kept.finds, &kept.choices)
        .into_iter()
        .filter(|(_, find)| {
            find.kind != Kind::Invite || find.target.is_some() || !linked.contains(&find.key)
        })
        .filter(|(_, find)| {
            let target = find.target.as_ref().and_then(|id| kept.finds.get(id));
            let record = match target.filter(|_| find.cancels) {
                Some(target) => &target.record,
                None => &find.record,
            };
            still_coming(record, today)
        })
        // Finds that say the same show as one.
        .filter(|(_, find)| {
            let same = serde_json::to_string(&(&find.record, find.cancels)).unwrap_or_default();
            let date = serde_json::to_string(&find.date).unwrap_or_default();
            seen.insert((find.key.clone(), find.sender.clone(), date, same))
        })
        .count())
}

/// What came without a click in the last seven days.
fn added(store: &Store, today: Date, zone: &TimeZone) -> anyhow::Result<Vec<(Item, When)>> {
    let kept = mail::finds(store)?;
    let linked = store.calendar_uids()?;
    let since = Zoned::now().timestamp().as_millisecond() - RECENT_MS;
    let until = Instant::now() + EXPAND;
    let mut items: Vec<(Item, When)> = shown(&kept.finds, &kept.choices)
        .into_iter()
        .filter(|s| came_by_itself(&s.find) && s.find.found_at >= since)
        .filter(|s| s.find.kind != Kind::Invite || !linked.contains(&s.key))
        .filter_map(|s| {
            let at = when(&s.record, today, zone, until)?;
            let item = Item {
                ids: s.ids,
                record: s.record,
                find: s.find,
                replaces: None,
            };
            Some((item, at))
        })
        .collect();
    items.sort_by_key(|(_, at)| (at.day, at.time));
    Ok(items)
}

fn facts(item: &Item, at: &When) -> Html {
    let find = &item.find;
    html! {
        div.title { (at.title) }
        div.meta {
            span {
                (long_day_words(at.day))
                @if let Some(time) = at.time { " at " (time.strftime("%H:%M").to_string()) }
            }
            @if !at.place.is_empty() { span { (at.place) } }
            span { "From " (find.from_words()) }
            @if !find.name.is_empty() && !find.sender.is_empty() { span { (find.sender) } }
            @if let Some(link) = &at.link {
                a href=(link) rel="noreferrer noopener" { "Open link (" (host(link)) ")" }
            }
        }
        @if !find.subject.is_empty() && find.subject != at.title {
            div.meta { span { "Subject: " (find.subject) } }
        }
        @if let Some(old) = &item.replaces {
            div.meta {
                span.badge.wait {
                    @if find.cancels { "Cancels " (old) } @else { "Changes " (old) }
                }
            }
        }
    }
}

fn button(id: &str, path: &str, words: &str, title: &str, quiet: bool) -> Html {
    html! {
        form method="post" action={ "/review/" (id) "/" (path) } {
            button.quiet[quiet] aria-label={ (words) " " (title) } { (words) }
        }
    }
}

pub async fn page(State(app): State<Arc<App>>) -> Result<Html, Failure> {
    let view = View::load(&app, "/review")?;
    let (waiting, added, mailboxes) = {
        let store = app.store();
        (
            waiting(&store, view.today, &view.zone)?,
            added(&store, view.today, &view.zone)?,
            store.mail_accounts()?.len(),
        )
    };
    let main = html! {
        div.top { h1 { "Review" } }
        p.muted { "Possible appointments from your email. Nothing is added until you choose." }
        @if waiting.is_empty() {
            p.empty {
                @if mailboxes == 0 {
                    "No mailbox is linked. Add one on " a href="/accounts" { "Accounts" } "."
                } @else {
                    "Nothing to review."
                }
            }
        } @else {
            ul.panel {
                @for (item, at) in &waiting {
                    li.row {
                        div.body { (facts(item, at)) }
                        div.buttons {
                            (button(&item.ids[0], "add", if item.find.cancels { "Cancel it" } else if item.replaces.is_some() { "Change" } else { "Add" }, &at.title, false))
                            @if !item.find.cancels {
                                a.button.quiet href={ "/review/" (item.ids[0]) } aria-label={ "Edit " (at.title) } { "Edit" }
                            }
                            (button(&item.ids[0], "ignore", "Ignore", &at.title, true))
                        }
                    }
                }
            }
        }
        @if !added.is_empty() {
            h2 { "Added automatically — last 7 days" }
            ul.panel {
                @for (item, at) in &added {
                    li.row {
                        div.body { (facts(item, at)) }
                        div.buttons { (button(&item.ids[0], "ignore", "Remove", &at.title, true)) }
                    }
                }
            }
        }
    };
    Ok(shell(&view, "Review", main))
}

fn choose(app: &App, id: &str, choice: MailChoice) -> Result<Response, Failure> {
    // Finds that say the same get the same answer.
    let ids = {
        let store = app.store();
        let zone = crate::time_zone(&store)?;
        waiting(&store, crate::today(&zone), &zone)?
            .into_iter()
            .find(|(item, _)| item.ids.iter().any(|i| i == id))
            .map_or_else(|| vec![id.to_owned()], |(item, _)| item.ids)
    };
    for id in &ids {
        if !app.decide(id, choice.clone())? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
    }
    Ok(Redirect::to("/review").into_response())
}

pub async fn accept(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    choose(&app, &id, answer("added"))
}

pub async fn ignore(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    choose(&app, &id, answer("ignored"))
}

fn answer(words: &str) -> MailChoice {
    MailChoice {
        choice: words.to_owned(),
        ..MailChoice::default()
    }
}

fn edit_form(app: &App, id: &str, error: Option<&str>) -> anyhow::Result<Option<Html>> {
    let view = View::load(app, "/review")?;
    let found = waiting(&app.store(), view.today, &view.zone)?
        .into_iter()
        .find(|(item, _)| item.ids.iter().any(|i| i == id));
    let Some((item, at)) = found else {
        return Ok(None);
    };
    let main = html! {
        div.top { h1 { "Edit" } }
        @if let Some(error) = error { p.message.bad role="alert" { (error) } }
        p.muted { "From " (item.find.from_words()) }
        form.panel.fields method="post" action={ "/review/" (id) } {
            label { span { "Title" } input name="title" value=(at.title) required maxlength="200"; }
            div.pair {
                label { span { "Date" } input type="date" name="date" value=(at.day) required; }
                label {
                    span { "Time, empty for all day" }
                    input type="time" name="time" value=[at.time.map(|t| t.strftime("%H:%M").to_string())];
                }
            }
            div.buttons { button { "Add" } a.button.quiet href="/review" { "Back" } }
        }
    };
    Ok(Some(shell(&view, "Edit", main)))
}

pub async fn edit_page(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    Ok(match edit_form(&app, &id, None)? {
        Some(page) => page.into_response(),
        None => Redirect::to("/review").into_response(),
    })
}

#[derive(Deserialize)]
pub struct EditForm {
    title: String,
    date: String,
    #[serde(default)]
    time: String,
}

pub async fn edit(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<EditForm>,
) -> Result<Response, Failure> {
    let title = form.title.trim();
    let day = form
        .date
        .parse::<Date>()
        .ok()
        .filter(|d| (1900..=2200).contains(&d.year()));
    let time = form.time.trim();
    let time_fits = time.is_empty() || time.parse::<Time>().is_ok();
    let Some(day) = day.filter(|_| !title.is_empty() && title.chars().count() <= 200 && time_fits)
    else {
        return Ok(
            match edit_form(&app, &id, Some("Give a title and a date."))? {
                Some(page) => (StatusCode::UNPROCESSABLE_ENTITY, page).into_response(),
                None => Redirect::to("/review").into_response(),
            },
        );
    };
    // A title left as it was is the mail's own words: it stays with the find, not in the
    // decision, which outlives the mailbox.
    let unchanged = mail::finds(&app.store())?
        .finds
        .get(&id)
        .and_then(Find::instance)
        .is_some_and(|instance| instance.title == title);
    choose(
        &app,
        &id,
        MailChoice {
            choice: "added".to_owned(),
            title: (!unchanged).then(|| title.to_owned()),
            day: Some(day.to_string()),
            time: (!time.is_empty()).then(|| time.to_owned()),
        },
    )
}

/// On, off and remove for one mailbox, and how the last check went.
fn controls(view: &View, app: &App, mailbox: &MailAccount) -> Html {
    let reading = app.mailing.reads(&mailbox.id);
    html! {
        div.head {
            div.body {
                div.title { @if mailbox.active { "Email on" } @else { "Email off" } }
                div.meta {
                    @if reading {
                        span { "Reading the mail now." }
                    } @else if let Some(at) = mailbox.checked_at {
                        span { "Checked " (moment(&view.zone, at, view.today)) }
                    }
                    @if mailbox.server { span { "Read by the server. Change it there." } }
                }
            }
            @if !mailbox.server {
                form method="post" action={ "/accounts/mail/" (mailbox.id) "/active" } {
                    input type="hidden" name="on" value=(if mailbox.active { "0" } else { "1" });
                    button.quiet aria-label={ (if mailbox.active { "Turn email off for " } else { "Turn email on for " }) (mailbox.address) } {
                        @if mailbox.active { "Turn off" } @else { "Turn on" }
                    }
                }
                form method="post" action={ "/accounts/mail/" (mailbox.id) "/remove" }
                    data-confirm="Remove this mailbox? Its password and the appointments found in it are deleted here and on connected PCs. No mail changes." {
                    button.quiet.danger aria-label={ "Remove email for " (mailbox.address) } { "Remove email" }
                }
            }
        }
        @if !mailbox.problem.is_empty() { p.message.bad { (mailbox.problem) } }
    }
}

/// The mail part of a calendar account's panel.
pub(crate) fn of_calendar_account(
    view: &View,
    app: &App,
    account: &CalendarAccount,
    mailboxes: &[MailAccount],
) -> Html {
    let found = mailboxes
        .iter()
        .find(|m| m.source == account.source && m.address.eq_ignore_ascii_case(&account.address));
    if let Some(mailbox) = found {
        return controls(view, app, mailbox);
    }
    html! {
        div.head {
            div.body {
                div.title { "Email off" }
                @if account.source == "google" {
                    div.meta { span { "The Google sign-in does not give access to mail. For email, add the mailbox below with an app password." } }
                }
            }
            @if account.source == "apple" && !account.server && app.server_address().is_none() {
                form method="post" action="/accounts/mail/reuse" {
                    input type="hidden" name="account" value=(account.id);
                    button.quiet aria-label={ "Turn email on for " (account.address) } { "Turn on" }
                }
            }
        }
    }
}

/// A mailbox without a calendar account.
pub(crate) fn mailbox_panel(view: &View, app: &App, mailbox: &MailAccount) -> Html {
    html! {
        div.panel.account {
            div.head {
                div.body {
                    div.title { b { (mailbox.address) } }
                    div.meta { span { @if mailbox.source == "google" { "Google" } @else { "Apple" } " mail" } }
                }
            }
            (controls(view, app, mailbox))
        }
    }
}

/// Adding a mailbox.
pub(crate) fn add_part(app: &App) -> Html {
    if let Some(server) = app.server_address() {
        return html! {
            p.muted { "This computer is connected to a server. Add mailboxes " a href={ (server) "/accounts" } { "on the server" } "; their appointments come here with sync." }
        };
    }
    html! {
        details.add {
            summary.button { "Add mailbox" }
            form.panel.fields method="post" action="/accounts/mail" {
                p.muted {
                    "ToDo-Hub reads the inbox to find appointments. It needs an app password, a password made "
                    "for one program only, not your normal password."
                }
                p.muted {
                    b { "Google: " }
                    "turn on 2-Step Verification for your Google account first. Then open "
                    a href="https://myaccount.google.com/apppasswords" rel="noreferrer noopener" { "myaccount.google.com/apppasswords" }
                    " and make one called ToDo-Hub. Some work or school accounts block app passwords, and so does "
                    "Advanced Protection. Changing your Google password cancels it."
                }
                p.muted {
                    b { "Apple: " }
                    "sign in at account.apple.com with two-factor authentication on, open Sign-In and Security, then "
                    "App-Specific Passwords, and make one called ToDo-Hub. Enter your iCloud Mail address below. "
                    "Changing your Apple password cancels it."
                }
                label {
                    span { "Mail from" }
                    select name="source" {
                        option value="google" { "Google (Gmail)" }
                        option value="apple" { "Apple (iCloud Mail)" }
                    }
                }
                label { span { "Email address" } input type="email" name="address" required maxlength="254" autocomplete="off"; }
                label { span { "App password" } input type="password" name="password" required maxlength="200" autocomplete="off"; }
                div.buttons { button { "Connect mailbox" } }
            }
        }
    }
}

fn after(app: &App, result: Result<(), String>, address: &str) -> Result<Response, Failure> {
    Ok(match result {
        Ok(()) => Redirect::to("/accounts").into_response(),
        Err(problem) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            accounts(app, Some(&problem), address)?,
        )
            .into_response(),
    })
}

#[derive(Deserialize)]
pub struct MailboxForm {
    source: String,
    address: String,
    password: String,
}

pub async fn add(
    State(app): State<Arc<App>>,
    Form(form): Form<MailboxForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        worker.add_mailbox(&form.source, &form.address, &form.password)
    })
    .await?;
    after(&app, result, "")
}

#[derive(Deserialize)]
pub struct ReuseForm {
    account: String,
}

pub async fn reuse(
    State(app): State<Arc<App>>,
    Form(form): Form<ReuseForm>,
) -> Result<Response, Failure> {
    let worker = app.clone();
    let result =
        tokio::task::spawn_blocking(move || worker.mail_for_calendar_account(&form.account))
            .await?;
    after(&app, result, "")
}

#[derive(Deserialize)]
pub struct ActiveForm {
    on: String,
}

pub async fn active(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Form(form): Form<ActiveForm>,
) -> Result<Response, Failure> {
    app.set_mail_active(&id, form.on == "1")?;
    Ok(Redirect::to("/accounts").into_response())
}

pub async fn remove(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    {
        // Held across both, so that a read under way writes nothing after the removal.
        let store = app.store();
        store.remove_mail_account(&id)?;
        app.mailing.renewed(&id);
    }
    tracing::info!("a mailbox was removed");
    Ok(Redirect::to("/accounts").into_response())
}

/// The Mail section of Settings, where mail is read here.
pub(crate) fn settings_part(app: &App) -> anyhow::Result<Html> {
    if app.server_address().is_some() {
        return Ok(html! {});
    }
    let (days, folders) = {
        let store = app.store();
        (mail::days(&store)?, mail::folders(&store)?.join("\n"))
    };
    Ok(html! {
        h2 { "Mail" }
        form.panel.fields method="post" action="/settings/mail" {
            label {
                span { "On the first check, read this many days back" }
                input type="number" name="days" value=(days) min="1" max="3650" required;
            }
            label {
                span { "Folders to read, one per line" }
                textarea name="folders" rows="3" maxlength="1000" { (folders) }
            }
            div.buttons { button { "Save" } }
        }
    })
}

#[derive(Deserialize)]
pub struct SettingsForm {
    days: u32,
    folders: String,
}

pub async fn save_settings(
    State(app): State<Arc<App>>,
    Form(form): Form<SettingsForm>,
) -> Result<Response, Failure> {
    {
        let store = app.store();
        let days = form.days.clamp(1, 3650);
        store.set_setting(DAYS_SETTING, &days.to_string())?;
        let folders: String = form.folders.chars().take(1000).collect();
        store.set_setting(FOLDERS_SETTING, folders.trim())?;
    }
    Ok(Redirect::to("/settings").into_response())
}
