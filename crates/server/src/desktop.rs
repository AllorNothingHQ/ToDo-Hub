//! What changes when this server is the inside of the Windows app. See docs/sync.md.

use std::net::SocketAddr;
use std::sync::Arc;

use aon_signin::{hash_token, read_cookie};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use jiff::tz::TimeZone;

use crate::App;

/// The cookie the app puts in its own window. It never leaves this computer.
pub const WINDOW_COOKIE: &str = "todohub_window";
/// A clock that is further off than this is worth telling about.
const CLOCK_LIMIT_MS: i64 = 5 * 60 * 1000;

/// The sync client of the app, as the Settings page uses it.
pub trait Link: Send + Sync {
    fn status(&self) -> LinkStatus;
    /// Connects to a server with a pairing code. Blocks. The error is for the person to read.
    fn connect(&self, address: &str, code: &str, name: &str) -> Result<(), String>;
    fn disconnect(&self) -> Result<(), String>;
    /// Asks the connected server to fetch its calendars now. Blocks.
    fn refresh_calendars(&self) {}
    /// Hands a Google sign-in to the server, sealed. Returns the code to type there. Blocks.
    fn send_google(&self, _secret: &[u8]) -> Result<String, String> {
        Err("This computer is not connected to a server.".to_owned())
    }
}

#[derive(Debug, Clone, Default)]
pub struct LinkStatus {
    /// The connected server's address.
    pub server: Option<String>,
    /// The name to offer for this computer.
    pub name: String,
    /// When the last sync went through.
    pub last_sync: Option<i64>,
    /// Why the latest try did not go through.
    pub problem: Option<String>,
    /// How far this computer's clock is behind the server's, in milliseconds.
    pub clock_offset: i64,
}

impl LinkStatus {
    /// The state in one line, or nothing while no server is connected.
    pub fn line(&self, zone: &TimeZone) -> Option<String> {
        self.server.as_ref()?;
        if let Some(problem) = &self.problem {
            return Some(problem.clone());
        }
        Some(match self.last_sync {
            Some(at) => {
                let now = jiff::Timestamp::now().to_zoned(zone.clone()).date();
                // Today needs no date.
                let when = crate::pages::moment(zone, at, now);
                format!("Synced {}", when.strip_prefix("Today ").unwrap_or(&when))
            }
            None => "Connecting".to_owned(),
        })
    }

    pub fn clock_differs(&self) -> bool {
        self.clock_offset.abs() > CLOCK_LIMIT_MS
    }
}

/// The app's vault, as the screens use it. Only the app has one.
pub trait Notes: Send + Sync {
    fn status(&self) -> NotesStatus;
    /// Asks the person for the vault folder. Blocks. The error is for the person to read.
    fn choose_folder(&self) -> Result<(), String>;
    /// Which folders are read, one per line, and whether notes may be changed.
    fn save(&self, include: &str, exclude: &str, writing: bool) -> Result<(), String>;
    /// Stops reading the vault.
    fn forget(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, Default)]
pub struct NotesStatus {
    pub folder: Option<String>,
    pub include: String,
    pub exclude: String,
    pub writing: bool,
    /// How many notes the last look read.
    pub notes: usize,
    /// Notes it could not read, each with why.
    pub unread: Vec<(String, String)>,
    pub problem: Option<String>,
    /// Grows when what the screens show of the vault has changed.
    pub revision: i64,
}

/// The app's windows and what Windows keeps for it.
pub trait Shell: Send + Sync {
    /// The widget's settings or the look changed. Returns at once.
    fn apply(&self);
    /// Shows the main window on this page of ours. Returns at once.
    fn open(&self, path: &str);
    fn starts_with_windows(&self) -> bool;
    /// The error is for the person to read.
    fn start_with_windows(&self, on: bool) -> Result<(), String>;
}

/// How the app runs the server.
pub struct Desktop {
    /// Random for each run. Every request has to carry it in [`WINDOW_COOKIE`].
    pub key: String,
    pub link: Arc<dyn Link>,
    pub notes: Arc<dyn Notes>,
    /// Opens an address in the person's browser.
    pub browser: Box<dyn Fn(&str) + Send + Sync>,
    pub shell: Arc<dyn Shell>,
}

/// In the app, refuses every request that does not carry the window key.
pub async fn only_the_window(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(desktop) = &app.desktop {
        let given = read_cookie(request.headers(), WINDOW_COOKIE);
        // Hashes, so the comparison takes no longer for a closer guess.
        if !peer.ip().is_loopback() || given.map(hash_token) != Some(hash_token(&desktop.key)) {
            return (StatusCode::FORBIDDEN, "Only ToDo-Hub's own window.").into_response();
        }
    }
    next.run(request).await
}
