//! The two routes a PC uses: pairing, and sync with its device token. No cookie is read here.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use aon_signin::{display_code, hash_token, limit_key, new_token, normalize_code};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use todo_hub_store::{Error, SyncRequest};

use crate::auth::Visitor;
use crate::google::Taken;
use crate::handover::Upload;
use crate::{App, Failure};

/// Device tokens start with this (S-TOK-1).
const TOKEN_PREFIX: &str = "th_";
/// The name pairing tries are counted under.
const PAIRING_KEY_NAME: &str = "(pairing)";
const CODE_LIFE: Duration = Duration::from_secs(10 * 60);
const CODE_LENGTH: usize = 16;
/// The characters of a code: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const NAME_LIMIT: usize = 100;
/// Room for one batch of changes.
const SYNC_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// The one pairing code that is waiting, as its hash, and until when.
#[derive(Default)]
pub struct Pairing(Option<(String, Instant)>);

impl App {
    /// A new code for one PC. An older one stops working.
    pub(crate) fn new_pairing_code(&self) -> String {
        let mut bytes = [0; CODE_LENGTH];
        getrandom::fill(&mut bytes).expect("the operating system gives no random bytes");
        let code: String = bytes
            .iter()
            .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
            .collect();
        let waiting = (hash_token(&code), Instant::now() + CODE_LIFE);
        self.pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0 = Some(waiting);
        display_code(&code)
    }

    /// A code made before the password changed connects nobody.
    pub(crate) fn drop_pairing_code(&self) {
        self.pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0 = None;
    }

    /// `true` once, for the code that is waiting.
    fn use_pairing_code(&self, typed: &str) -> bool {
        let hash = hash_token(&normalize_code(typed));
        let mut pairing = self.pairing.lock().unwrap_or_else(PoisonError::into_inner);
        let good = pairing
            .0
            .as_ref()
            .is_some_and(|(waiting, until)| *waiting == hash && Instant::now() < *until);
        if good {
            pairing.0 = None;
        }
        good
    }
}

pub fn router(app: Arc<App>) -> Router<Arc<App>> {
    Router::new()
        .route("/api/sync", post(sync))
        .route("/api/calendars", get(calendars))
        .route("/api/calendars/refresh", post(refresh_calendars))
        .route("/api/google/offer", get(google_offer))
        .route("/api/google", post(google_upload))
        // The token is checked before the body is read.
        .route_layer(from_fn_with_state(app.clone(), require_device))
        .route_layer(DefaultBodyLimit::max(SYNC_BODY_LIMIT))
        .merge(
            Router::new()
                .route("/api/pair", post(pair))
                .route_layer(DefaultBodyLimit::max(4 * 1024)),
        )
}

async fn require_device(
    State(app): State<Arc<App>>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    // Nothing syncs before the first login, and a reset closes it again.
    if app.ensure_setup_code()? {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let known = match token {
        Some(token) => app.store().use_device(&hash_token(token))?,
        None => false,
    };
    if !known {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    Ok(next.run(request).await)
}

async fn sync(
    State(app): State<Arc<App>>,
    Json(request): Json<SyncRequest>,
) -> Result<Response, Failure> {
    let answer = app.store().serve_sync(&request);
    match answer {
        Ok(answer) => Ok(Json(answer).into_response()),
        Err(Error::BadRecord) => {
            tracing::warn!("sync refused: a change that cannot be stored");
            Ok(StatusCode::BAD_REQUEST.into_response())
        }
        Err(error) => Err(error.into()),
    }
}

/// What a connected PC shows of this server's calendars. No password is in it.
async fn calendars(State(app): State<Arc<App>>) -> Result<Response, Failure> {
    let snapshot = app.store().calendar_snapshot()?;
    Ok(Json(snapshot).into_response())
}

async fn refresh_calendars(State(app): State<Arc<App>>) -> Result<Response, Failure> {
    tokio::task::spawn_blocking(move || app.fetch_calendars(true)).await??;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The server's half of the key for one Google sign-in from a PC.
async fn google_offer(State(app): State<Arc<App>>) -> Response {
    match app.google_offer() {
        Some(offer) => Json(offer).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// A sealed Google sign-in. It only waits until a signed-in person takes it.
async fn google_upload(State(app): State<Arc<App>>, Json(upload): Json<Upload>) -> StatusCode {
    match app.google_upload(&upload) {
        Taken::Waits => {
            tracing::info!("a PC sent a Google sign-in; it waits on the Accounts page");
            StatusCode::NO_CONTENT
        }
        Taken::Full => StatusCode::TOO_MANY_REQUESTS,
        Taken::Junk => StatusCode::BAD_REQUEST,
    }
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    name: String,
}

#[derive(Serialize)]
struct Paired {
    token: String,
}

async fn pair(
    State(app): State<Arc<App>>,
    Extension(visitor): Extension<Visitor>,
    Json(request): Json<PairRequest>,
) -> Result<Response, Failure> {
    if app.ensure_setup_code()? {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let client = &visitor.client;
    let key = limit_key(client, PAIRING_KEY_NAME);
    let Some(attempt) = app.limiter.attempt(&key) else {
        tracing::warn!(%client, "pairing refused: too many tries");
        return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
    };
    if !app.use_pairing_code(&request.code) {
        tracing::warn!(%client, "pairing failed: wrong or old code");
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let mut name: String = request
        .name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_LIMIT)
        .collect();
    if name.is_empty() {
        name = "PC".to_owned();
    }
    let token = new_token(TOKEN_PREFIX);
    let saved = app.store().add_device(&name, &hash_token(&token));
    if let Err(error) = saved {
        attempt.give_back();
        return Err(error.into());
    }
    app.limiter.success(&key);
    tracing::info!(pc = ?name, %client, "a PC was connected");
    Ok(Json(Paired { token }).into_response())
}
