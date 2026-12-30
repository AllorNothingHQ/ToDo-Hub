use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::lock;

/// Where the time comes from. Apps use the system clock; tests use [`Clock::manual`] and move it by hand.
///
/// Waiting times use the monotonic clock, so a corrected system time (a Raspberry Pi sets it some seconds
/// after the start) ends no block early. Only ID tokens are compared with the time of day.
#[derive(Clone, Debug, Default)]
pub struct Clock(Option<Arc<Manual>>);

#[derive(Debug)]
struct Manual {
    unix: i64,
    moved: Mutex<Duration>,
}

impl Clock {
    /// The clock of the machine.
    #[must_use]
    pub fn system() -> Self {
        Self(None)
    }

    /// A clock for tests that shows `unix` (seconds since 1970) and moves only with [`Clock::advance`].
    /// Clones move together.
    #[must_use]
    pub fn manual(unix: i64) -> Self {
        Self(Some(Arc::new(Manual { unix, moved: Mutex::default() })))
    }

    /// Moves a manual clock forward.
    ///
    /// # Panics
    /// On the system clock.
    pub fn advance(&self, by: Duration) {
        *lock(&self.0.as_ref().expect("only a manual clock can be moved").moved) += by;
    }

    /// Seconds since 1970.
    #[must_use]
    pub fn unix(&self) -> i64 {
        self.0.as_ref().map_or_else(unix_now, |m| m.unix.saturating_add_unsigned(lock(&m.moved).as_secs()))
    }

    /// Time since some fixed moment. It never goes back.
    pub(crate) fn elapsed(&self) -> Duration {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        self.0.as_ref().map_or_else(|| START.elapsed(), |m| *lock(&m.moved))
    }
}

/// The system time in seconds since 1970: the `now` of `totp_verify` and `check_id_token`.
#[must_use]
pub fn unix_now() -> i64 {
    let seconds = |d: Duration| i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or_else(|e| -seconds(e.duration()), seconds)
}
