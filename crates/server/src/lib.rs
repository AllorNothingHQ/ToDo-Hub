//! The ToDo-Hub web server.

mod actions;
mod api;
mod auth;
mod calendar_pages;
mod calendars;
mod desktop;
mod google;
pub mod handover;
mod mail;
mod mail_pages;
mod net;
mod notes;
mod pages;
mod reminders;
mod widget;

pub use desktop::{Desktop, Link, LinkStatus, Notes, NotesStatus, Shell, WINDOW_COOKIE};
pub use net::{Limits, serve_router};
pub use reminders::reminder_settings;
pub use widget::Widget;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use aon_signin::{Limiter, Proxies, Sealer, SetupCode, key_path};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use todo_hub_calendars::Rules;
use todo_hub_calendars::google::Endpoints;
use todo_hub_store::Store;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

/// This computer only. The container opens the port to the network itself.
const DEFAULT_ADDRESS: &str = "127.0.0.1:20190";
const DEFAULT_USERNAME: &str = "admin";
const HEALTHCHECK_LIMIT: Duration = Duration::from_secs(3);
/// Password hashes computed at the same time; each takes 19 MB.
const HASHES_AT_ONCE: usize = 2;
/// The database file in the data folder.
pub const DATABASE: &str = "todo-hub.db";

/// The settings that come from the environment.
#[derive(Default)]
pub struct Config {
    pub data_dir: PathBuf,
    pub auth_username: String,
    pub trusted_proxies: String,
    pub cors_origins: String,
    /// Where calendar passwords may be sent.
    pub calendars: Rules,
    /// Where Google is.
    pub google: Endpoints,
    /// Where mail servers are.
    pub mail: todo_hub_mail::Rules,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let data_dir = var("TODOHUB_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                if cfg!(windows) {
                    Some(PathBuf::from(var("LOCALAPPDATA")?).join("ToDo-Hub"))
                } else {
                    let base = var("XDG_DATA_HOME")
                        .map(PathBuf::from)
                        .or_else(|| Some(PathBuf::from(var("HOME")?).join(".local/share")))?;
                    Some(base.join("todo-hub"))
                }
            })
            .context("set TODOHUB_DATA_DIR to the folder for your data")?;
        Ok(Self {
            data_dir,
            auth_username: var("AUTH_USERNAME")
                .map(|name| name.trim().to_owned())
                .unwrap_or_else(|| DEFAULT_USERNAME.to_owned()),
            trusted_proxies: var("TRUSTED_PROXIES").unwrap_or_default(),
            cors_origins: var("CORS_ORIGINS").unwrap_or_default(),
            calendars: Rules::from_env(),
            google: Endpoints::from_env(),
            mail: todo_hub_mail::Rules::from_env(),
        })
    }
}

/// What every request shares.
pub struct App {
    store: Mutex<Store>,
    setup: SetupCode,
    limiter: Limiter,
    proxies: Proxies,
    cors_origins: Vec<String>,
    auth_username: String,
    hashing: Arc<Semaphore>,
    pairing: Mutex<api::Pairing>,
    /// Seals calendar passwords with the key file in the data folder.
    sealer: Sealer,
    calendars: Rules,
    fetching: calendars::Fetching,
    mail: todo_hub_mail::Rules,
    mailing: calendars::Fetching,
    google_endpoints: Endpoints,
    google: google::Google,
    /// Grows with each change made in the widget or from a notification, so that the main
    /// window reads its page again.
    elsewhere: AtomicI64,
    /// Set when this server is the inside of the Windows app.
    desktop: Option<Desktop>,
}

impl App {
    /// Opens the database and, while nobody has claimed it, makes a setup code. `announce` gets
    /// each new code; it is the only way to read one.
    pub fn open(
        config: Config,
        announce: impl Fn(&str) + Send + Sync + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        Self::build(config, announce, None)
    }

    /// The server inside the Windows app: it answers only its own window. Listen on 127.0.0.1.
    pub fn open_desktop(
        config: Config,
        announce: impl Fn(&str) + Send + Sync + 'static,
        desktop: Desktop,
    ) -> anyhow::Result<Arc<Self>> {
        Self::build(config, announce, Some(desktop))
    }

    fn build(
        config: Config,
        announce: impl Fn(&str) + Send + Sync + 'static,
        desktop: Option<Desktop>,
    ) -> anyhow::Result<Arc<Self>> {
        let store = open_store(&config.data_dir)?;
        store.ensure_first_user(&config.auth_username)?;
        // Here and not in `open_store`: a command run as another user must not make the file.
        let key = key_path("", &config.data_dir, None);
        let sealer = Sealer::from_file(&key)
            .with_context(|| format!("cannot read or make {}", key.display()))?;
        if sealer.created() {
            tracing::info!(file = %key.display(), "made a new key file; back it up with the data");
        }
        let (proxies, bad) = Proxies::parse(&config.trusted_proxies);
        if !bad.is_empty() {
            tracing::warn!(?bad, "TRUSTED_PROXIES: not an address or network");
        }
        let cors_origins = config
            .cors_origins
            .split(',')
            .map(|origin| origin.trim().to_owned())
            .filter(|origin| !origin.is_empty())
            .collect();
        let app = Arc::new(Self {
            store: Mutex::new(store),
            setup: SetupCode::new(announce),
            limiter: Limiter::new(),
            proxies,
            cors_origins,
            auth_username: config.auth_username,
            hashing: Arc::new(Semaphore::new(HASHES_AT_ONCE)),
            pairing: Mutex::default(),
            sealer,
            calendars: config.calendars,
            fetching: Default::default(),
            mail: config.mail,
            mailing: Default::default(),
            google_endpoints: config.google,
            google: Default::default(),
            elsewhere: AtomicI64::new(0),
            desktop,
        });
        app.ensure_setup_code()?;
        Ok(app)
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes a form sent from the widget.
    fn came_from(&self, back: Option<&str>) {
        if back == Some("/widget") {
            self.elsewhere.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// While the account has no password, a setup code is waiting. Read from the database every
    /// time, because `reset-password` runs in another process.
    fn ensure_setup_code(&self) -> anyhow::Result<bool> {
        let unclaimed = self.store().unclaimed_user(&self.auth_username)?.is_some();
        if unclaimed {
            self.setup.ensure();
        }
        Ok(unclaimed)
    }
}

fn open_store(folder: &std::path::Path) -> anyhow::Result<Store> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let path = folder.join(DATABASE);
    Store::open(&path).with_context(|| format!("cannot open {}", path.display()))
}

/// Clears the password, so that the running server shows a new setup code.
pub fn reset_password(config: &Config) -> anyhow::Result<()> {
    ensure!(
        config.data_dir.join(DATABASE).is_file(),
        "no database in {}",
        config.data_dir.display()
    );
    let store = open_store(&config.data_dir)?;
    match store.unclaim(&config.auth_username)? {
        Some(_) => println!(
            "Password cleared and all sessions ended. The server log shows a new setup code."
        ),
        None => println!("There is no account yet."),
    }
    Ok(())
}

/// The time zone from Settings, or else the computer's.
fn time_zone(store: &Store) -> anyhow::Result<TimeZone> {
    Ok(store
        .setting("timezone")?
        .and_then(|name| TimeZone::get(&name).ok())
        .unwrap_or_else(TimeZone::system))
}

fn date_in(zone: &TimeZone, milliseconds: i64) -> Date {
    jiff::Timestamp::from_millisecond(milliseconds)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(zone.clone())
        .date()
}

fn today(zone: &TimeZone) -> Date {
    date_in(zone, jiff::Timestamp::now().as_millisecond())
}

/// An unexpected failure: the log has the cause, the visitor does not.
struct Failure(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        tracing::error!(error = %format!("{:#}", self.0), "request failed");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. The server log says what.",
        )
            .into_response()
    }
}

fn asset(kind: &'static str, content: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(kind)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        content,
    )
        .into_response()
}

/// Builds every route the server answers. [`serve`] gives it the peer address it needs.
pub fn router(app: Arc<App>) -> Router {
    // Everything added here needs a sign-in.
    let signed_in = Router::new()
        .route("/", get(pages::today_page))
        .route("/upcoming", get(pages::upcoming_page))
        .route("/calendar", get(calendar_pages::calendar_page))
        .route(
            "/accounts",
            get(calendar_pages::accounts_page).post(calendar_pages::add_account),
        )
        .route(
            "/accounts/{id}/remove",
            post(calendar_pages::remove_account),
        )
        .route("/calendars/refresh", post(calendar_pages::refresh))
        .route("/accounts/mail", post(mail_pages::add))
        .route("/accounts/mail/reuse", post(mail_pages::reuse))
        .route("/accounts/mail/{id}/active", post(mail_pages::active))
        .route("/accounts/mail/{id}/remove", post(mail_pages::remove))
        .route("/settings/mail", post(mail_pages::save_settings))
        .route("/review", get(mail_pages::page))
        .route(
            "/review/{id}",
            get(mail_pages::edit_page).post(mail_pages::edit),
        )
        .route("/review/{id}/add", post(mail_pages::accept))
        .route("/review/{id}/ignore", post(mail_pages::ignore))
        .route("/calendars/{id}", post(calendar_pages::choose))
        .route("/lists", get(pages::inbox_page).post(actions::add_list))
        .route(
            "/lists/{id}",
            get(pages::list_page).post(actions::rename_list),
        )
        .route("/lists/{id}/delete", post(actions::delete_list))
        .route("/tags/{tag}", get(pages::tag_page))
        .route("/tasks", post(actions::add_task))
        .route(
            "/tasks/{id}",
            get(pages::task_page).post(actions::edit_task),
        )
        .route("/tasks/{id}/done", post(actions::set_done))
        .route("/tasks/{id}/delete", post(actions::delete_task))
        .route(
            "/settings",
            get(pages::settings_page).post(actions::save_settings),
        )
        .route("/settings/password", post(auth::change_password))
        .route("/version", get(pages::version))
        .route("/vault", get(notes::page))
        .route("/vault/{id}", get(notes::task_page).post(notes::edit))
        .route("/vault/{id}/done", post(notes::set_done))
        .route("/vault/{id}/note", post(notes::add_note))
        .route("/vault/{id}/dismiss", post(notes::dismiss))
        .route_layer(from_fn_with_state(app.clone(), auth::require_user));
    // A server has PCs to manage; the app has a server to connect to.
    let signed_in = if app.desktop.is_some() {
        signed_in.merge(
            Router::new()
                .route("/settings/sync", post(actions::connect))
                .route("/settings/sync/disconnect", post(actions::disconnect))
                .route("/settings/vault", post(notes::save_settings))
                .route("/settings/vault/folder", post(notes::choose_folder))
                .route("/settings/vault/forget", post(notes::forget))
                .route("/widget/pin", post(widget::pin))
                .route("/settings/widget", post(widget::save_settings))
                .route("/settings/reminders", post(reminders::save_settings))
                .route("/accounts/google", post(calendar_pages::sign_in_google))
                .route(
                    "/accounts/google/cancel",
                    post(calendar_pages::cancel_google),
                )
                .route_layer(from_fn_with_state(app.clone(), auth::require_user)),
        )
    } else {
        signed_in.merge(
            Router::new()
                .route("/settings/pcs", post(actions::add_pc))
                .route("/settings/pcs/{id}/remove", post(actions::remove_pc))
                .route("/accounts/pending/{id}", post(calendar_pages::take_pending))
                .route(
                    "/accounts/pending/{id}/refuse",
                    post(calendar_pages::refuse_pending),
                )
                .route_layer(from_fn_with_state(app.clone(), auth::require_user)),
        )
    };
    let api = if app.desktop.is_some() {
        Router::new()
    } else {
        api::router(app.clone())
    };

    // The widget has a page of its own for "not signed in yet": the setup code stays in the
    // main window. In the app, every request already carries the window key.
    let widget = if app.desktop.is_some() {
        Router::new()
            .route("/widget", get(widget::page))
            .route("/widget/open", post(widget::open))
    } else {
        Router::new()
    };

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/app.css",
            get(|| async { asset("text/css; charset=utf-8", include_str!("../assets/app.css")) }),
        )
        .route(
            "/widget.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../assets/widget.js"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../assets/app.js"),
                )
            }),
        )
        .route("/setup", get(auth::setup_page).post(auth::claim))
        .route("/login", get(auth::login_page).post(auth::sign_in))
        .route("/logout", post(auth::sign_out))
        .merge(signed_in)
        .merge(widget)
        .layer(DefaultBodyLimit::max(256 * 1024))
        .merge(api)
        .layer(from_fn_with_state(app.clone(), auth::guard))
        .layer(from_fn_with_state(app.clone(), desktop::only_the_window))
        .layer(from_fn(auth::security_headers))
        .with_state(app)
}

/// The address to listen on, from `TODOHUB_ADDR`.
pub fn address_from_env() -> anyhow::Result<SocketAddr> {
    let text = match std::env::var("TODOHUB_ADDR") {
        Ok(text) => text,
        Err(std::env::VarError::NotPresent) => DEFAULT_ADDRESS.to_owned(),
        Err(error) => return Err(error).context("TODOHUB_ADDR is not readable"),
    };
    text.parse()
        .with_context(|| format!("TODOHUB_ADDR must look like {DEFAULT_ADDRESS}, not {text:?}"))
}

/// Answers on `listener` with the usual limits until `stop` is done.
pub async fn serve(
    listener: tokio::net::TcpListener,
    app: Arc<App>,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()> {
    serve_router(listener, router(app), Limits::default(), stop).await
}

/// Asks the running server on this computer whether it is healthy.
pub async fn healthcheck(mut address: SocketAddr) -> anyhow::Result<()> {
    if address.ip().is_unspecified() {
        address.set_ip(match address {
            SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        });
    }
    let Ok(result) = tokio::time::timeout(HEALTHCHECK_LIMIT, ask_health(address)).await else {
        bail!("no answer from {address} in time");
    };
    result
}

async fn ask_health(address: SocketAddr) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect(address).await?;
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    ensure!(
        answer.starts_with("HTTP/1.1 200 "),
        "the server is not healthy"
    );
    Ok(())
}
