//! Adding Google accounts: the sign-in started in the Windows app, the handover to a server, and
//! the server's approval. See docs/calendars.md.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aon_signin::{hash_token, new_token};
use serde::{Deserialize, Serialize};
use todo_hub_calendars::google::{self, Credentials, SignIn, Signed};

use crate::App;
use crate::handover::{Offer, ServerKey, Upload, typed_code};

/// How long a person has to finish at Google.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long an offer and a waiting account last.
const WAIT_LIMIT: Duration = Duration::from_secs(10 * 60);
const MAX_OFFERS: usize = 8;
const MAX_PENDING: usize = 3;
const MAX_TRIES: u32 = 5;
const VALUE_LIMIT: usize = 512;
const CLIENT_ID: &str = "google_client_id";
const CLIENT_SECRET: &str = "google_client_secret";
const CLIENT_OWNER: &str = "google-client";

/// Where a sign-in started in this app stands.
#[derive(Default)]
pub(crate) enum State {
    #[default]
    Idle,
    Waiting(SignIn),
    Failed(String),
    /// Handed to the server, which waits for this code.
    Sent {
        address: String,
        code: String,
    },
}

/// An account a connected app sent, until a signed-in person takes it.
struct Pending {
    id: String,
    address: String,
    credentials: Credentials,
    code: String,
    tries: u32,
    made: Instant,
}

#[derive(Default)]
pub(crate) struct Google {
    state: Mutex<State>,
    offers: Mutex<Vec<(String, ServerKey, Instant)>>,
    pending: Mutex<Vec<Pending>>,
    /// Grows with each sign-in, so that an older one reports nothing any more.
    turn: AtomicU64,
    /// Grows when the Accounts page has something new to show.
    revision: AtomicU64,
}

/// What the app sends to its server, sealed.
#[derive(Serialize, Deserialize)]
struct Handed {
    address: String,
    #[serde(flatten)]
    credentials: Credentials,
}

/// A waiting account, as the page shows it.
pub(crate) struct Waiting {
    pub id: String,
    pub address: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A client ID, secret or token as they can be: one word of printable characters.
fn plain(value: &str) -> bool {
    !value.is_empty() && value.len() <= VALUE_LIMIT && value.bytes().all(|b| b.is_ascii_graphic())
}

/// What became of an upload.
pub(crate) enum Taken {
    Waits,
    /// Too many accounts wait already.
    Full,
    Junk,
}

impl App {
    pub(crate) fn google_revision(&self) -> u64 {
        self.google.revision.load(Ordering::SeqCst)
    }

    fn google_changed(&self) {
        self.google.revision.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn sign_in_state<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&lock(&self.google.state))
    }

    /// The client ID of the last sign-in here, and whether its secret is kept.
    pub(crate) fn saved_client(&self) -> anyhow::Result<Option<String>> {
        let store = self.store();
        let secret = store.setting(CLIENT_SECRET)?;
        Ok(store
            .setting(CLIENT_ID)?
            .filter(|id| !id.is_empty() && secret.is_some()))
    }

    fn saved_secret(&self, client_id: &str) -> anyhow::Result<Option<String>> {
        if self.saved_client()?.as_deref() != Some(client_id) {
            return Ok(None);
        }
        let Some(sealed) = self.store().setting(CLIENT_SECRET)? else {
            return Ok(None);
        };
        Ok(self.sealer.open(&sealed, CLIENT_OWNER).ok())
    }

    fn save_client(&self, client_id: &str, secret: &str) -> anyhow::Result<()> {
        let sealed = self.sealer.seal(secret, CLIENT_OWNER)?;
        let store = self.store();
        store.set_setting(CLIENT_ID, client_id)?;
        store.set_setting(CLIENT_SECRET, &sealed)?;
        Ok(())
    }

    /// Starts a sign-in in the person's browser. The error is for the person.
    pub(crate) fn start_google_sign_in(
        self: &Arc<Self>,
        client_id: &str,
        secret: &str,
    ) -> Result<(), String> {
        let failed = |error: &dyn std::fmt::Display| {
            tracing::error!(%error, "a Google sign-in was not started");
            "Something went wrong. The log says what.".to_owned()
        };
        let Some(desktop) = &self.desktop else {
            return Err("Sign in with the ToDo-Hub Windows app.".to_owned());
        };
        // Copying often brings spaces along.
        let client_id: String = client_id.chars().filter(|c| !c.is_whitespace()).collect();
        let mut secret: String = secret.chars().filter(|c| !c.is_whitespace()).collect();
        if secret.is_empty() {
            secret = self
                .saved_secret(&client_id)
                .map_err(|e| failed(&e))?
                .unwrap_or_default();
        }
        if !plain(&client_id) || !plain(&secret) {
            return Err("Enter the client ID and the client secret.".to_owned());
        }
        self.cancel_google_sign_in();
        self.save_client(&client_id, &secret)
            .map_err(|e| failed(&e))?;
        let turn = self.google.turn.load(Ordering::SeqCst);
        let app = self.clone();
        let done = move |signed: Result<Signed, google::Error>| {
            let outcome = match signed {
                Ok(signed) => app.take_sign_in(signed),
                Err(error) => Err(error.to_string()),
            };
            if app.google.turn.load(Ordering::SeqCst) == turn {
                *lock(&app.google.state) = match &outcome {
                    Ok(None) => State::Idle,
                    Ok(Some((address, code))) => State::Sent {
                        address: address.clone(),
                        code: code.clone(),
                    },
                    Err(words) => State::Failed(words.clone()),
                };
                app.google_changed();
            }
            outcome.map(drop)
        };
        let running = google::sign_in(
            &self.google_endpoints,
            &client_id,
            &secret,
            SIGN_IN_LIMIT,
            done,
        )
        .map_err(|e| failed(&e))?;
        let url = running.url.clone();
        *lock(&self.google.state) = State::Waiting(running);
        self.google_changed();
        (desktop.browser)(&url);
        Ok(())
    }

    /// Stops a running sign-in and clears what the last one said.
    pub(crate) fn cancel_google_sign_in(&self) {
        let mut state = lock(&self.google.state);
        self.google.turn.fetch_add(1, Ordering::SeqCst);
        if let State::Waiting(running) = &*state {
            running.cancel();
        }
        *state = State::Idle;
        drop(state);
        self.google_changed();
    }

    /// A finished sign-in is kept here, or goes to the server. For the server: the account and
    /// the code to type there.
    fn take_sign_in(self: &Arc<Self>, signed: Signed) -> Result<Option<(String, String)>, String> {
        let link = self
            .desktop
            .as_ref()
            .filter(|_| self.server_address().is_some())
            .map(|desktop| desktop.link.clone());
        let handed = Handed {
            address: signed.address,
            credentials: signed.credentials,
        };
        if let Some(link) = link {
            let secret = serde_json::to_vec(&handed).map_err(|e| e.to_string())?;
            let code = link.send_google(&secret)?;
            return Ok(Some((handed.address, code)));
        }
        let secret = serde_json::to_string(&handed.credentials).map_err(|e| e.to_string())?;
        self.keep_account("google", &handed.address, &secret, signed.calendars, false)?;
        Ok(None)
    }

    /// The server's half of one upload.
    pub(crate) fn google_offer(&self) -> Option<Offer> {
        let key = ServerKey::new()?;
        let offer = Offer {
            id: new_token(""),
            key: key.public(),
        };
        let mut offers = lock(&self.google.offers);
        offers.retain(|(_, _, made)| made.elapsed() < WAIT_LIMIT);
        if offers.len() >= MAX_OFFERS {
            offers.remove(0);
        }
        offers.push((offer.id.clone(), key, Instant::now()));
        Some(offer)
    }

    /// Takes an upload. Nothing is kept or sent to Google until a person takes it on the page.
    pub(crate) fn google_upload(&self, upload: &Upload) -> Taken {
        let key = {
            let mut offers = lock(&self.google.offers);
            let at = offers
                .iter()
                .position(|(id, _, made)| *id == upload.id && made.elapsed() < WAIT_LIMIT);
            at.map(|at| offers.remove(at).1)
        };
        let Some((secret, code)) = key.and_then(|key| key.open(upload)) else {
            return Taken::Junk;
        };
        let Ok(handed) = serde_json::from_slice::<Handed>(&secret) else {
            return Taken::Junk;
        };
        let credentials = handed.credentials;
        let words = [
            &credentials.client_id,
            &credentials.client_secret,
            &credentials.refresh_token,
        ];
        let address = handed.address;
        if !words.iter().all(|w| plain(w))
            || address.len() > 254
            || !address.contains('@')
            || address.chars().any(char::is_control)
        {
            return Taken::Junk;
        }
        let mut pending = lock(&self.google.pending);
        pending.retain(|p| p.made.elapsed() < WAIT_LIMIT);
        // Refused, not made room for: a waiting account is never pushed out unseen.
        if pending.len() >= MAX_PENDING {
            return Taken::Full;
        }
        pending.push(Pending {
            id: new_token(""),
            address,
            credentials,
            code,
            tries: 0,
            made: Instant::now(),
        });
        drop(pending);
        self.google_changed();
        Taken::Waits
    }

    pub(crate) fn waiting_accounts(&self) -> Vec<Waiting> {
        let mut pending = lock(&self.google.pending);
        pending.retain(|p| p.made.elapsed() < WAIT_LIMIT);
        pending
            .iter()
            .map(|p| Waiting {
                id: p.id.clone(),
                address: p.address.clone(),
            })
            .collect()
    }

    pub(crate) fn refuse_waiting(&self, id: &str) {
        lock(&self.google.pending).retain(|p| p.id != id);
        self.google_changed();
    }

    /// Takes a waiting account if the code is the app's. Blocks. The error is for the person.
    pub(crate) fn take_waiting(self: &Arc<Self>, id: &str, typed: &str) -> Result<(), String> {
        let credentials = {
            let mut pending = lock(&self.google.pending);
            let at = pending
                .iter()
                .position(|p| p.id == id && p.made.elapsed() < WAIT_LIMIT)
                .ok_or("This account is not waiting any more. Sign in again in the Windows app.")?;
            if hash_token(&typed_code(typed)) != hash_token(&typed_code(&pending[at].code)) {
                pending[at].tries += 1;
                if pending[at].tries >= MAX_TRIES {
                    pending.remove(at);
                    return Err(
                        "Too many wrong codes. The account was dropped. Sign in again in the Windows app."
                            .to_owned(),
                    );
                }
                return Err(
                    "That is not the code the Windows app shows. If it was typed correctly, someone may be listening in your network: refuse the account."
                        .to_owned(),
                );
            }
            pending.remove(at).credentials
        };
        self.google_changed();
        // The address is what Google says, not what was sent.
        let (address, calendars) = google::look(&self.google_endpoints, &credentials)
            .map_err(|error| error.to_string())?;
        let secret = serde_json::to_string(&credentials).map_err(|e| e.to_string())?;
        self.keep_account("google", &address, &secret, calendars, true)
    }
}
