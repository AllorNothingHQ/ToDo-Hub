//! The PC's side of sync: connects to a server with a pairing code, then exchanges changes with
//! it for as long as the app runs. See docs/sync.md.

mod address;
mod notes;
#[cfg(windows)]
mod token;

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use address::server_address;
pub use notes::{Keeper, Keeping, Picker};
use serde::{Deserialize, Serialize};
use todo_hub_server::handover::{self, Offer};
use todo_hub_server::{DATABASE, Link, LinkStatus};
use todo_hub_store::{CalendarSnapshot, CalendarState, Store, SyncAnswer};
#[cfg(windows)]
pub use token::TokenFile;

/// How often the server is asked for news.
const EVERY: Duration = Duration::from_secs(3);
/// How often the database is looked at for a change of our own to send at once.
const LOOK: Duration = Duration::from_millis(500);
const REQUEST_LIMIT: Duration = Duration::from_secs(20);
const ANSWER_LIMIT: u64 = 8 * 1024 * 1024;
/// All of the server's appointments in one answer.
const CALENDAR_LIMIT: u64 = 32 * 1024 * 1024;
/// The server asks Apple while this waits.
const REFRESH_LIMIT: Duration = Duration::from_secs(120);
/// Exchanges in one go, at most. The rest follows with the next one.
const ROUNDS: usize = 1000;
const SERVER: &str = "sync_server";

const UNREACHABLE: &str = "Server not reachable";
const REMOVED: &str = "The server no longer accepts this PC. Connect it again.";

/// Where the device token is kept, protected.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, String>;
    fn save(&self, token: &str) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

#[derive(Serialize)]
struct PairRequest<'a> {
    code: &'a str,
    name: &'a str,
}

#[derive(Deserialize)]
struct Paired {
    token: String,
}

pub struct Client {
    store: Mutex<Store>,
    tokens: Box<dyn TokenStore>,
    status: Mutex<LinkStatus>,
    agent: ureq::Agent,
    /// Held during an exchange, a connect and a disconnect, so that they never overlap.
    busy: Mutex<()>,
    stopping: Mutex<bool>,
    wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn words(error: impl std::fmt::Display) -> String {
    tracing::warn!(%error, "sync failed");
    "Something went wrong on this computer. The log says what.".to_owned()
}

fn computer_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "My PC".to_owned())
}

impl Client {
    pub fn open(data_dir: &Path, tokens: Box<dyn TokenStore>) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
        let store = Store::open(&data_dir.join(DATABASE)).map_err(|error| error.to_string())?;
        let status = LinkStatus {
            server: store
                .setting(SERVER)
                .map_err(|error| error.to_string())?
                .filter(|server| !server.is_empty()),
            name: computer_name(),
            clock_offset: store.clock_offset().map_err(|error| error.to_string())?,
            ..LinkStatus::default()
        };
        let agent = ureq::Agent::config_builder()
            // A redirect could take the token somewhere else.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            // A proxy from the environment would see the token on a plain connection.
            .proxy(None)
            .timeout_global(Some(REQUEST_LIMIT))
            .user_agent("ToDo-Hub")
            .build()
            .into();
        Ok(Self {
            store: Mutex::new(store),
            tokens,
            status: Mutex::new(status),
            agent,
            busy: Mutex::new(()),
            stopping: Mutex::new(false),
            wake: Condvar::new(),
        })
    }

    /// One full exchange with the server, if one is connected. The status says how it went.
    pub fn sync(&self) {
        let _busy = lock(&self.busy);
        let Some(server) = lock(&self.status).server.clone() else {
            return;
        };
        let result = self.exchange(&server);
        let offset = lock(&self.store).clock_offset().unwrap_or_default();
        let mut status = lock(&self.status);
        status.clock_offset = offset;
        match result {
            Ok(()) => {
                status.last_sync = Some(jiff::Timestamp::now().as_millisecond());
                status.problem = None;
            }
            Err(problem) => status.problem = Some(problem),
        }
    }

    fn exchange(&self, server: &str) -> Result<(), String> {
        let token = self.tokens.load()?.ok_or_else(|| REMOVED.to_owned())?;
        for _ in 0..ROUNDS {
            let (request, sent) = lock(&self.store).sync_request().map_err(words)?;
            // The database is free while the request is on its way.
            let mut response = self
                .agent
                .post(format!("{server}/api/sync"))
                .header("Authorization", format!("Bearer {token}"))
                .send_json(&request)
                .map_err(|_| UNREACHABLE.to_owned())?;
            match response.status().as_u16() {
                200 => {}
                401 => return Err(REMOVED.to_owned()),
                403 => return Err("The server is waiting for its first login.".to_owned()),
                400 => return Err("The server refused a change. Update both sides.".to_owned()),
                code => return Err(format!("The server answered with error {code}.")),
            }
            let answer: SyncAnswer = response
                .body_mut()
                .with_config()
                .limit(ANSWER_LIMIT)
                .read_json()
                .map_err(|_| UNREACHABLE.to_owned())?;
            let more = lock(&self.store)
                .finish_sync(&sent, &answer)
                .map_err(words)?;
            if !more {
                if let Some(calendars) = &answer.calendars {
                    self.take_calendars(server, &token, calendars)?;
                }
                return Ok(());
            }
        }
        Ok(())
    }

    /// Takes over the server's calendars when they differ from the copy here.
    fn take_calendars(
        &self,
        server: &str,
        token: &str,
        state: &CalendarState,
    ) -> Result<(), String> {
        let have = lock(&self.store).mirrored_rev().map_err(words)?;
        if have.as_deref() != Some(state.rev.as_str()) {
            let mut response = self
                .agent
                .get(format!("{server}/api/calendars"))
                .config()
                .timeout_global(Some(REFRESH_LIMIT))
                .build()
                .header("Authorization", format!("Bearer {token}"))
                .call()
                .map_err(|_| UNREACHABLE.to_owned())?;
            if response.status().as_u16() != 200 {
                return Err("The server did not hand over its calendars.".to_owned());
            }
            let snapshot: CalendarSnapshot = response
                .body_mut()
                .with_config()
                .limit(CALENDAR_LIMIT)
                .read_json()
                .map_err(|_| UNREACHABLE.to_owned())?;
            lock(&self.store)
                .apply_calendar_snapshot(&snapshot)
                .map_err(words)?;
        }
        lock(&self.store)
            .set_server_fetched(&state.fetched)
            .map_err(words)
    }

    fn pair(&self, server: &str, code: &str, name: &str) -> Result<String, String> {
        let mut response = self
            .agent
            .post(format!("{server}/api/pair"))
            .send_json(PairRequest { code, name })
            .map_err(|_| "That server is not reachable. Check the address.".to_owned())?;
        match response.status().as_u16() {
            200 => {}
            401 => {
                return Err(
                    "The server does not take that code. Make a new one under Settings there."
                        .to_owned(),
                );
            }
            403 => return Err("Finish the first login on the server first.".to_owned()),
            429 => return Err("Too many tries. Wait 15 minutes and try again.".to_owned()),
            _ => return Err("That address does not answer like a ToDo-Hub server.".to_owned()),
        }
        let paired: Paired = response
            .body_mut()
            .read_json()
            .map_err(|_| "That address does not answer like a ToDo-Hub server.".to_owned())?;
        Ok(paired.token)
    }

    fn stopped_after(&self, wait: Duration) -> bool {
        let stopping = lock(&self.stopping);
        let (stopping, _) = self
            .wake
            .wait_timeout_while(stopping, wait, |stopping| !*stopping)
            .unwrap_or_else(PoisonError::into_inner);
        *stopping
    }

    /// Syncs on a thread of its own: at once after a change here, and every few seconds.
    pub fn run(self: Arc<Self>) -> Running {
        let client = self.clone();
        let thread = std::thread::spawn(move || {
            let mut last: Option<Instant> = None;
            loop {
                let waiting = lock(&client.store).has_unsent().unwrap_or(false);
                // While the server is away, unsent changes do not make it try more often.
                let failing = lock(&client.status).problem.is_some();
                if (waiting && !failing) || last.is_none_or(|at| at.elapsed() >= EVERY) {
                    client.sync();
                    last = Some(Instant::now());
                }
                if client.stopped_after(LOOK) {
                    return;
                }
            }
        });
        Running {
            client: self,
            thread,
        }
    }
}

/// The background thread of [`Client::run`].
pub struct Running {
    client: Arc<Client>,
    thread: JoinHandle<()>,
}

impl Running {
    pub fn stop(self) {
        *lock(&self.client.stopping) = true;
        self.client.wake.notify_all();
        let _ = self.thread.join();
    }
}

impl Link for Client {
    fn status(&self) -> LinkStatus {
        lock(&self.status).clone()
    }

    fn refresh_calendars(&self) {
        let Some(server) = lock(&self.status).server.clone() else {
            return;
        };
        let Ok(Some(token)) = self.tokens.load() else {
            return;
        };
        let asked = self
            .agent
            .post(format!("{server}/api/calendars/refresh"))
            .config()
            .timeout_global(Some(REFRESH_LIMIT))
            .build()
            .header("Authorization", format!("Bearer {token}"))
            // The server takes a write without an Origin only as JSON.
            .header("Content-Type", "application/json")
            .send_empty();
        // Not reachable: the sync status already says so.
        if let Err(error) = asked {
            tracing::warn!(%error, "the server was not asked to fetch");
        }
        self.sync();
    }

    fn send_google(&self, secret: &[u8]) -> Result<String, String> {
        const NOT_SENT: &str = "The server did not take the sign-in. Update it and try again.";
        const FULL: &str = "Other accounts already wait on the server. Add or refuse them there, then sign in again.";
        let server = lock(&self.status)
            .server
            .clone()
            .ok_or_else(|| "This computer is not connected to a server.".to_owned())?;
        let token = self.tokens.load()?.ok_or_else(|| REMOVED.to_owned())?;
        let bearer = format!("Bearer {token}");
        let mut response = self
            .agent
            .get(format!("{server}/api/google/offer"))
            .header("Authorization", &bearer)
            .call()
            .map_err(|_| UNREACHABLE.to_owned())?;
        match response.status().as_u16() {
            200 => {}
            401 => return Err(REMOVED.to_owned()),
            _ => return Err(NOT_SENT.to_owned()),
        }
        let offer: Offer = response
            .body_mut()
            .read_json()
            .map_err(|_| NOT_SENT.to_owned())?;
        let (upload, code) = handover::seal(&offer, secret).ok_or_else(|| NOT_SENT.to_owned())?;
        let response = self
            .agent
            .post(format!("{server}/api/google"))
            .header("Authorization", &bearer)
            .send_json(&upload)
            .map_err(|_| UNREACHABLE.to_owned())?;
        match response.status().as_u16() {
            204 => Ok(code),
            429 => Err(FULL.to_owned()),
            _ => Err(NOT_SENT.to_owned()),
        }
    }

    fn connect(&self, address: &str, code: &str, name: &str) -> Result<(), String> {
        let server = server_address(address)?;
        {
            let _busy = lock(&self.busy);
            let token = self.pair(&server, code, name)?;
            self.tokens.save(&token)?;
            let store = lock(&self.store);
            // This server may not have anything yet: send all of it.
            store.reset_sync().map_err(words)?;
            store.drop_server_calendars().map_err(words)?;
            store.set_setting(SERVER, &server).map_err(words)?;
            let mut status = lock(&self.status);
            status.server = Some(server);
            status.problem = None;
            status.last_sync = None;
        }
        self.sync();
        Ok(())
    }

    fn disconnect(&self) -> Result<(), String> {
        let _busy = lock(&self.busy);
        self.tokens.clear()?;
        let store = lock(&self.store);
        store.set_setting(SERVER, "").map_err(words)?;
        store.reset_sync().map_err(words)?;
        store.drop_server_calendars().map_err(words)?;
        let mut status = lock(&self.status);
        status.server = None;
        status.problem = None;
        status.last_sync = None;
        Ok(())
    }
}
