use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use crate::{Clock, lock};

/// The settings of a [`Limiter`]. The default is the spec's: 10 failures per key and 50 per client address
/// in 15 minutes.
#[derive(Clone, Copy, Debug)]
pub struct LimiterOptions {
    /// Failures in `window` that block a key (S-RATE-1). 0 means 10.
    pub max: u32,
    /// How long failures count. Zero means 15 minutes.
    pub window: Duration,
    /// Failures in `window`, over all names, that block a client address (S-RATE-4). `None`: no cap. It is
    /// never below `max`.
    pub max_per_client: Option<u32>,
}

impl Default for LimiterOptions {
    fn default() -> Self {
        Self { max: 10, window: Duration::from_secs(15 * 60), max_per_client: Some(50) }
    }
}

/// Counts failed sign-in tries per key (S-RATE-1, S-RATE-2) and per client address (S-RATE-4). Use
/// [`Limiter::attempt`] before the password check, so tries that arrive together cannot all pass (S-RATE-5).
#[derive(Debug, Default)]
pub struct Limiter {
    options: LimiterOptions,
    clock: Clock,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    hits: HashMap<String, Hit>,
    /// Client address: its keys in `hits`.
    clients: HashMap<String, HashSet<String>>,
    /// Old keys are removed when there are more keys than this.
    clean_at: usize,
    /// How many [`Hit`]s were made: the `id` of the next one.
    made: u64,
}

#[derive(Debug)]
struct Hit {
    id: u64,
    count: u32,
    first: Duration,
}

/// Fewer keys than this are never cleaned up.
const CLEAN_AT: usize = 10_000;

/// Builds the key from the client address and the user name (in any case). The address cap (S-RATE-4) reads
/// the address from it, so build every key with this function. Use the account's own user name once the
/// account is found (S-RATE-1).
#[must_use]
pub fn limit_key(client: &str, username: &str) -> String {
    format!("{client}|{}", username.to_lowercase())
}

fn address(key: &str) -> Option<&str> {
    key.split_once('|').map(|(client, _)| client)
}

impl State {
    fn forget(&mut self, key: &str) {
        self.hits.remove(key);
        let Some(client) = address(key) else { return };
        if let Some(keys) = self.clients.get_mut(client) {
            keys.remove(key);
            if keys.is_empty() {
                self.clients.remove(client);
            }
        }
    }
}

impl Limiter {
    /// A limiter with the spec's settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A limiter with other settings, or with a manual clock in a test.
    #[must_use]
    pub fn with(mut options: LimiterOptions, clock: Clock) -> Self {
        if options.max == 0 {
            options.max = LimiterOptions::default().max;
        }
        if options.window.is_zero() {
            options.window = LimiterOptions::default().window;
        }
        options.max_per_client = options.max_per_client.map(|cap| cap.max(options.max));
        Self { options, clock, state: Mutex::default() }
    }

    fn live(&self, hit: &Hit) -> bool {
        self.clock.elapsed().saturating_sub(hit.first) <= self.options.window
    }

    /// Whether `key` has used up its tries (S-RATE-1), or its client address the tries of all names together
    /// (S-RATE-4). Both get the same answer. It counts nothing: before a password or code check use
    /// [`Limiter::attempt`].
    #[must_use]
    pub fn blocked(&self, key: &str) -> bool {
        self.is_blocked(&lock(&self.state), key)
    }

    fn is_blocked(&self, state: &State, key: &str) -> bool {
        let count = |key: &str| state.hits.get(key).filter(|hit| self.live(hit)).map_or(0, |hit| hit.count);
        if count(key) >= self.options.max {
            return true;
        }
        let (Some(cap), Some(client)) = (self.options.max_per_client, address(key)) else { return false };
        let keys = state.clients.get(client).into_iter().flatten();
        keys.fold(0_u32, |sum, key| sum.saturating_add(count(key))) >= cap
    }

    /// Checks `key` as [`Limiter::blocked`] does and counts the try, in one step (S-RATE-5). `None`: blocked,
    /// nothing is counted, answer "too many tries". Call it before the password hash. Then:
    /// - wrong password or code: nothing, the try is counted;
    /// - signed in: [`Limiter::success`];
    /// - right password, second step still to come: nothing, the try stays counted (S-2FA-5);
    /// - no answer about the password or code (an internal error, busy): [`Attempt::give_back`].
    ///
    /// Unlike a setup code's [`Reservation`](crate::Reservation), a dropped attempt stays counted: the hash of
    /// a cancelled request still runs.
    #[must_use = "None means blocked"]
    pub fn attempt(&self, key: &str) -> Option<Attempt<'_>> {
        let mut state = lock(&self.state);
        if self.is_blocked(&state, key) {
            return None;
        }
        let id = self.count(&mut state, key);
        Some(Attempt { limiter: self, key: key.to_owned(), id })
    }

    /// Records one failed try. Do not call it for a try that [`Limiter::attempt`] counted.
    pub fn fail(&self, key: &str) {
        self.count(&mut lock(&self.state), key);
    }

    /// Adds one try to `key` and returns the id of its counter.
    fn count(&self, state: &mut State, key: &str) -> u64 {
        let id = match state.hits.get_mut(key) {
            Some(hit) if self.live(hit) => {
                hit.count = hit.count.saturating_add(1);
                hit.id
            }
            _ => {
                let id = state.made;
                state.made += 1;
                state.hits.insert(key.to_owned(), Hit { id, count: 1, first: self.clock.elapsed() });
                if let Some(client) = address(key) {
                    state.clients.entry(client.to_owned()).or_default().insert(key.to_owned());
                }
                id
            }
        };
        if state.hits.len() > state.clean_at.max(CLEAN_AT) {
            let old: Vec<String> =
                state.hits.iter().filter(|(_, hit)| !self.live(hit)).map(|(key, _)| key.clone()).collect();
            for key in &old {
                state.forget(key);
            }
            // Not again before the number doubles, or a flood would make every failure walk all keys.
            state.clean_at = state.hits.len() * 2;
        }
        id
    }

    /// Clears the counter of `key`. The failures of other names from the same address stay (S-RATE-4).
    pub fn success(&self, key: &str) {
        lock(&self.state).forget(key);
    }

    #[cfg(test)]
    pub(crate) fn window(&self) -> Duration {
        self.options.window
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        lock(&self.state).hits.len()
    }
}

/// A try that [`Limiter::attempt`] counted. Dropping it leaves the try counted.
#[derive(Debug)]
pub struct Attempt<'a> {
    limiter: &'a Limiter,
    key: String,
    id: u64,
}

impl Attempt<'_> {
    /// Takes this try out of the count. After a success for the key or the end of the window it does nothing,
    /// so it never takes back another request's try.
    pub fn give_back(self) {
        let mut state = lock(&self.limiter.state);
        let Some(hit) = state.hits.get_mut(&self.key).filter(|hit| hit.id == self.id) else { return };
        hit.count -= 1;
        if hit.count == 0 {
            state.forget(&self.key);
        }
    }
}
