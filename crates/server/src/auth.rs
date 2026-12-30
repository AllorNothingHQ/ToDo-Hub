//! The wiring of the copied `aon-signin` module: no sign-in rules of our own.

use std::net::SocketAddr;
use std::sync::Arc;

use aon_signin::{
    RequestInfo, SESSION_MAX_AGE, SetupRefused, check_policy, hash_password, hash_token,
    is_machine, limit_key, new_token, read_cookie, session_cookie, verify, verify_dummy,
};
use axum::Extension;
use axum::extract::{ConnectInfo, Form, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use todo_hub_store::User;

use crate::{App, Failure, pages};

const COOKIE: &str = "todohub_session";
/// The name the setup code is counted under.
const SETUP_KEY_NAME: &str = "(setup)";
/// Longer names are cut before they are counted and logged.
const NAME_LIMIT: usize = 100;

/// A try that ended in an error of ours says nothing about the password, so it is not counted.
macro_rules! or_give_back {
    ($attempt:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => {
                $attempt.give_back();
                return Err(error.into());
            }
        }
    };
}

/// What the guard learned about the request.
#[derive(Clone)]
pub struct Visitor {
    pub client: String,
    local: bool,
    https: bool,
    /// The request comes from this computer (S-NET-7).
    machine: bool,
}

/// The signed-in account and the hash of its session.
#[derive(Clone)]
pub struct Session {
    pub user: User,
    token_hash: String,
}

pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
        // Not no-referrer: a plain-HTTP LAN page would then post "Origin: null".
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Refuses writes from other sites and notes who is asking.
pub async fn guard(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let (mut parts, body) = request.into_parts();
    let info = RequestInfo::new(&parts, peer);
    if !app.proxies.check_write(&info, &app.cors_origins, &[]) {
        return Ok((StatusCode::FORBIDDEN, "Cross-site request refused.").into_response());
    }
    let client = app.proxies.client(&info);
    let visitor = Visitor {
        client: client.address,
        local: client.local,
        https: app.proxies.is_https(&info),
        machine: is_machine(&info),
    };
    parts.extensions.insert(visitor);
    app.ensure_setup_code()?;
    Ok(next.run(Request::from_parts(parts, body)).await)
}

fn session_of(app: &App, headers: &HeaderMap) -> anyhow::Result<Option<Session>> {
    let Some(token) = read_cookie(headers, COOKIE) else {
        return Ok(None);
    };
    let token_hash = hash_token(token);
    let user = app.store().session_user(&token_hash)?;
    Ok(user.map(|user| Session { user, token_hash }))
}

/// The app's own window is signed in once the account is claimed. Only requests with the window
/// key get this far in the app (see `desktop`), and they must come from this computer.
fn window_session(app: &App, request: &Request) -> anyhow::Result<Option<Session>> {
    let visitor = request.extensions().get::<Visitor>();
    if app.desktop.is_none() || !visitor.is_some_and(|visitor| visitor.machine) {
        return Ok(None);
    }
    let user = app.store().first_account(&app.auth_username)?;
    Ok(user
        .filter(|user| !user.password_hash.is_empty())
        .map(|user| Session {
            user,
            token_hash: String::new(),
        }))
}

pub async fn require_user(
    State(app): State<Arc<App>>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    if app.ensure_setup_code()? {
        return Ok(Redirect::to("/setup").into_response());
    }
    let session = match window_session(&app, &request)? {
        Some(session) => session,
        None => match session_of(&app, request.headers())? {
            Some(session) => session,
            None => return Ok(Redirect::to("/login").into_response()),
        },
    };
    request.extensions_mut().insert(session);
    Ok(next.run(request).await)
}

/// Runs a password hash away from the request threads, a few at a time.
async fn slowly<T: Send + 'static>(
    app: &App,
    work: impl FnOnce() -> T + Send + 'static,
) -> anyhow::Result<T> {
    let turn = app.hashing.clone().acquire_owned().await?;
    // The turn goes with the work: a visitor who hangs up does not stop a running hash.
    let job = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        work()
    });
    Ok(job.await?)
}

/// A new session for `user`, as the answer that sets its cookie.
fn start_session(app: &App, user: &User, hash: &str, https: bool) -> anyhow::Result<Response> {
    let token = new_token("");
    let expires = jiff::Timestamp::now().as_millisecond() + SESSION_MAX_AGE.as_millis() as i64;
    let started = app
        .store()
        .add_session(&hash_token(&token), &user.id, hash, expires)?;
    if !started {
        // The password changed while it was being checked.
        return Ok(Redirect::to("/login").into_response());
    }
    let cookie = session_cookie(COOKIE, &token, https, SESSION_MAX_AGE);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response())
}

const NOT_LOCAL: &str = "First login only works from your own network. Open ToDo-Hub there, or set TRUSTED_PROXIES if a proxy is in between.";
const TOO_MANY: &str = "Too many tries. Wait 15 minutes and try again.";

fn password_problem(password: &str, repeat: &str) -> Option<&'static str> {
    if password != repeat {
        Some("The two passwords are not the same.")
    } else if check_policy(password).is_err() {
        Some("Use a password of at least 12 characters and at most 256 bytes.")
    } else {
        None
    }
}

pub async fn setup_page(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
) -> Result<Response, Failure> {
    app.ensure_setup_code()?;
    // The account's stored name: AUTH_USERNAME may have changed since it was made.
    let Some(user) = app.store().unclaimed_user(&app.auth_username)? else {
        return Ok(Redirect::to("/login").into_response());
    };
    if !visitor.local {
        return Ok((StatusCode::FORBIDDEN, NOT_LOCAL).into_response());
    }
    Ok(pages::setup(&user.username, app.desktop.is_some(), None).into_response())
}

#[derive(Deserialize)]
pub struct ClaimForm {
    code: String,
    password: String,
    repeat: String,
}

pub async fn claim(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
    Form(form): Form<ClaimForm>,
) -> Result<Response, Failure> {
    let Some(user) = app.store().unclaimed_user(&app.auth_username)? else {
        return Ok(Redirect::to("/login").into_response());
    };
    if !visitor.local {
        return Ok((StatusCode::FORBIDDEN, NOT_LOCAL).into_response());
    }
    let refuse = |status: StatusCode, message: &str| {
        let in_app = app.desktop.is_some();
        Ok((status, pages::setup(&user.username, in_app, Some(message))).into_response())
    };
    let client = &visitor.client;
    let key = limit_key(client, SETUP_KEY_NAME);
    let Some(attempt) = app.limiter.attempt(&key) else {
        return refuse(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    };
    let reserved = match app.setup.reserve(&form.code) {
        Ok(reserved) => reserved,
        Err(SetupRefused::Wrong) => {
            tracing::warn!(%client, "first login failed: wrong setup code");
            return refuse(
                StatusCode::UNAUTHORIZED,
                "That code is not right. The server log shows the current one.",
            );
        }
        Err(SetupRefused::Busy) => {
            attempt.give_back();
            return refuse(
                StatusCode::CONFLICT,
                "Another first login is running. Try again.",
            );
        }
    };
    if let Some(problem) = password_problem(&form.password, &form.repeat) {
        attempt.give_back();
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, problem);
    }
    let password = form.password;
    let hash = or_give_back!(
        attempt,
        slowly(&app, move || hash_password(&password)).await
    );
    app.drop_pairing_code();
    let saved = app.store().claim(&user.id, &hash);
    if !or_give_back!(attempt, saved) {
        attempt.give_back();
        return Ok(Redirect::to("/login").into_response());
    }
    reserved.commit();
    app.limiter.success(&key);
    tracing::info!(user = ?user.username, %client, "first login done");
    Ok(start_session(&app, &user, &hash, visitor.https)?)
}

pub async fn login_page(State(app): State<Arc<App>>) -> Result<Response, Failure> {
    if app.ensure_setup_code()? {
        return Ok(Redirect::to("/setup").into_response());
    }
    // The app's window needs no password.
    if app.desktop.is_some() {
        return Ok(Redirect::to("/").into_response());
    }
    Ok(pages::login(None).into_response())
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

pub async fn sign_in(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
    Form(form): Form<LoginForm>,
) -> Result<Response, Failure> {
    if app.ensure_setup_code()? {
        return Ok(Redirect::to("/setup").into_response());
    }
    let typed: String = form
        .username
        .trim()
        .to_lowercase()
        .chars()
        .take(NAME_LIMIT)
        .collect();
    let user = app.store().user_by_name(&typed)?;
    // The account's own name in the key, so another spelling gets no new tries.
    let name = user.as_ref().map_or(typed, |user| user.username.clone());
    let client = &visitor.client;
    let key = limit_key(client, &name);
    let refuse = |status: StatusCode, message: &str| {
        Ok((status, pages::login(Some(message))).into_response())
    };
    let Some(attempt) = app.limiter.attempt(&key) else {
        tracing::warn!(user = ?name, %client, "sign-in refused: too many tries");
        return refuse(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    };
    let stored = user
        .as_ref()
        .map(|user| user.password_hash.clone())
        .filter(|hash| !hash.is_empty());
    let password = form.password;
    let check = slowly(&app, move || match stored {
        Some(stored) => {
            let checked = verify(&password, &stored);
            let new_hash = (checked.ok && checked.needs_rehash).then(|| hash_password(&password));
            (checked.ok, new_hash)
        }
        None => {
            verify_dummy(&password);
            (false, None)
        }
    })
    .await;
    let (checked, new_hash) = or_give_back!(attempt, check);
    let Some(user) = user.filter(|_| checked) else {
        tracing::warn!(user = ?name, %client, "sign-in failed: wrong name or password");
        return refuse(StatusCode::UNAUTHORIZED, "Wrong username or password.");
    };
    let mut current = user.password_hash.clone();
    if let Some(hash) = new_hash
        && app.store().replace_password(&user.id, &current, &hash)?
    {
        current = hash;
    }
    app.limiter.success(&key);
    tracing::info!(user = ?user.username, %client, "signed in");
    Ok(start_session(&app, &user, &current, visitor.https)?)
}

pub async fn sign_out(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    if let Some(session) = session_of(&app, &headers)? {
        app.store().end_session(&session.token_hash)?;
        tracing::info!(user = ?session.user.username, client = %visitor.client, "signed out");
    }
    let cookie = session_cookie(COOKIE, "", visitor.https, std::time::Duration::ZERO);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/login")).into_response())
}

#[derive(Deserialize)]
pub struct PasswordForm {
    current: String,
    password: String,
    repeat: String,
}

pub async fn change_password(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
    Extension(session): Extension<Session>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, Failure> {
    let user = &session.user;
    let client = &visitor.client;
    let refuse = |status: StatusCode, message: &str| {
        Ok((
            status,
            pages::settings(&app, user, pages::Notice::Text(message))?,
        )
            .into_response())
    };
    let key = limit_key(client, &user.username);
    let Some(attempt) = app.limiter.attempt(&key) else {
        return refuse(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    };
    let (current, stored) = (form.current, user.password_hash.clone());
    let check = slowly(&app, move || verify(&current, &stored).ok).await;
    if !or_give_back!(attempt, check) {
        tracing::warn!(user = ?user.username, %client, "password change failed: wrong password");
        return refuse(
            StatusCode::UNAUTHORIZED,
            "The current password is not right.",
        );
    }
    if let Some(problem) = password_problem(&form.password, &form.repeat) {
        attempt.give_back();
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, problem);
    }
    let password = form.password;
    let hash = or_give_back!(
        attempt,
        slowly(&app, move || hash_password(&password)).await
    );
    {
        let store = app.store();
        store.set_password(&user.id, &hash)?;
        store.end_other_sessions(&user.id, &session.token_hash)?;
    }
    app.drop_pairing_code();
    app.limiter.success(&key);
    tracing::info!(user = ?user.username, %client, "password changed");
    Ok(Redirect::to("/settings?saved=password").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, HASHES_AT_ONCE};

    #[tokio::test]
    async fn a_hash_keeps_its_turn_when_the_request_is_dropped() {
        let folder = tempfile::tempdir().unwrap();
        let config = Config {
            data_dir: folder.path().into(),
            auth_username: "sample".into(),
            ..Config::default()
        };
        let app = App::open(config, |_| {}).unwrap();
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        let work = slowly(&app, move || wait.recv());
        let dropped = tokio::time::timeout(std::time::Duration::from_millis(100), work).await;
        assert!(dropped.is_err());
        assert_eq!(app.hashing.available_permits(), HASHES_AT_ONCE - 1);
        finish.send(()).unwrap();
    }
}
