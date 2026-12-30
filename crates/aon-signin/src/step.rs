use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use crate::{Clock, hash_token, lock, new_token};

/// How long a pending second step lives (S-2FA-5).
pub const SECOND_STEP_TTL: Duration = Duration::from_secs(5 * 60);
/// Wrong codes that end a pending second step (S-2FA-5).
pub const MAX_SECOND_STEP_TRIES: u32 = 5;

/// The settings of a [`SecondStep`]. A value of zero means the default.
#[derive(Clone, Copy, Debug)]
pub struct SecondStepOptions {
    /// How long a pending step lives.
    pub ttl: Duration,
    /// Wrong codes that end it.
    pub max_tries: u32,
    /// Pending steps that are kept at most.
    pub max: usize,
}

impl Default for SecondStepOptions {
    fn default() -> Self {
        Self { ttl: SECOND_STEP_TTL, max_tries: MAX_SECOND_STEP_TRIES, max: 10_000 }
    }
}

/// The pending second steps between a correct password and a right code (S-2FA-5).
///
/// For S-2FA-6 (enrolment required) use a second `SecondStep`, so its tokens cannot pass the code step.
#[derive(Default)]
pub struct SecondStep {
    options: SecondStepOptions,
    clock: Clock,
    /// Key: the hash of the token.
    pending: Mutex<HashMap<String, Entry>>,
}

struct Entry {
    user: String,
    expires: Duration,
    tries: u32,
    busy: bool,
}

impl fmt::Debug for SecondStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecondStep").field("options", &self.options).finish_non_exhaustive()
    }
}

/// Too many sign-ins are waiting for their second step. Try again later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingFull;

impl fmt::Display for PendingFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many sign-ins are waiting")
    }
}

impl std::error::Error for PendingFull {}

/// Why [`SecondStep::begin_check`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepRefused {
    /// The step is unknown, used, expired or ended after too many wrong codes. Ask for the password again.
    Ended,
    /// Another check with the same token is running. This is not a wrong try.
    Busy,
}

/// Why [`SecondStep::check`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckError<E> {
    /// See [`StepRefused::Ended`].
    Ended,
    /// See [`StepRefused::Busy`].
    Busy,
    /// The closure failed. This is not a wrong try and the step stays.
    Failed(E),
}

impl fmt::Display for StepRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ended => "the second step ended; sign in again",
            Self::Busy => "the second step is being checked",
        })
    }
}

impl std::error::Error for StepRefused {}

impl<E: fmt::Display> fmt::Display for CheckError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => StepRefused::Ended.fmt(f),
            Self::Busy => StepRefused::Busy.fmt(f),
            Self::Failed(e) => e.fmt(f),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for CheckError<E> {}

/// The answer of [`SecondStep::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    /// The code is right and the step is used up: make the session.
    Right {
        /// The user that `begin` was called with.
        user: String,
    },
    /// The code is wrong: a failed try for the limiter.
    Wrong {
        /// The user that `begin` was called with.
        user: String,
    },
}

impl SecondStep {
    /// With the spec's settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// With other settings, or with a manual clock in a test.
    #[must_use]
    pub fn with(mut options: SecondStepOptions, clock: Clock) -> Self {
        let usual = SecondStepOptions::default();
        if options.ttl.is_zero() {
            options.ttl = usual.ttl;
        }
        if options.max_tries == 0 {
            options.max_tries = usual.max_tries;
        }
        if options.max == 0 {
            options.max = usual.max;
        }
        Self { options, clock, pending: Mutex::default() }
    }

    /// Starts a pending second step for `user` and returns its token. Send the token in an `HttpOnly` cookie
    /// (`session_cookie` with [`SECOND_STEP_TTL`]) or in a hidden form field, never in the address.
    ///
    /// # Errors
    /// [`PendingFull`] if too many steps are waiting.
    ///
    /// # Panics
    /// If the operating system gives no random bytes.
    pub fn begin(&self, user: &str) -> Result<String, PendingFull> {
        let (token, now) = (new_token(""), self.clock.elapsed());
        let mut pending = lock(&self.pending);
        if pending.len() >= self.options.max {
            pending.retain(|_, entry| now < entry.expires || entry.busy);
            if pending.len() >= self.options.max {
                return Err(PendingFull);
            }
        }
        let entry = Entry { user: user.to_owned(), expires: now + self.options.ttl, tries: 0, busy: false };
        pending.insert(hash_token(&token), entry);
        Ok(token)
    }

    /// Runs `read` on the live entry of `key`. An expired entry is removed.
    fn live<T>(&self, key: &str, read: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        let mut pending = lock(&self.pending);
        let entry = pending.get_mut(key)?;
        if self.clock.elapsed() < entry.expires {
            return Some(read(entry));
        }
        pending.remove(key);
        None
    }

    /// The user of a live pending step, without using it. For an enrolment page.
    #[must_use]
    pub fn peek(&self, token: &str) -> Option<String> {
        self.live(&hash_token(token), |entry| entry.user.clone())
    }

    /// Reserves the pending step of `token` for one check. Check the code (`totp_verify` or
    /// `use_backup_code`), save the new last step or the remaining backup codes, and then call
    /// [`StepCheck::right`] or [`StepCheck::wrong`]. A check that is dropped without either, also by a panic or
    /// a cancelled request, is not a wrong try and the step stays.
    ///
    /// # Errors
    /// See [`StepRefused`].
    pub fn begin_check(&self, token: &str) -> Result<StepCheck<'_>, StepRefused> {
        let key = hash_token(token);
        let reserve = |entry: &mut Entry| (!std::mem::replace(&mut entry.busy, true)).then(|| entry.user.clone());
        match self.live(&key, reserve) {
            None => Err(StepRefused::Ended),
            Some(None) => Err(StepRefused::Busy),
            Some(Some(user)) => Ok(StepCheck { steps: self, key, user }),
        }
    }

    /// [`SecondStep::begin_check`] around a closure that gets the user, checks the code and saves the new last
    /// step or the remaining backup codes. `Ok(true)` means that the code is right.
    ///
    /// # Errors
    /// See [`CheckError`].
    pub fn check<E>(&self, token: &str, check: impl FnOnce(&str) -> Result<bool, E>) -> Result<Checked, CheckError<E>> {
        let running = self.begin_check(token).map_err(|refused| match refused {
            StepRefused::Ended => CheckError::Ended,
            StepRefused::Busy => CheckError::Busy,
        })?;
        let user = running.user.clone();
        if check(&user).map_err(CheckError::Failed)? {
            running.right();
            Ok(Checked::Right { user })
        } else {
            running.wrong();
            Ok(Checked::Wrong { user })
        }
    }

    /// Removes a pending step, for example on "cancel".
    pub fn end(&self, token: &str) {
        lock(&self.pending).remove(&hash_token(token));
    }
}

/// One running check of a pending step. See [`SecondStep::begin_check`].
#[must_use = "a dropped check is not counted"]
pub struct StepCheck<'a> {
    steps: &'a SecondStep,
    key: String,
    user: String,
}

impl fmt::Debug for StepCheck<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepCheck").field("user", &self.user).finish_non_exhaustive()
    }
}

impl StepCheck<'_> {
    /// The user that `begin` was called with.
    #[must_use]
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The code is right and saved as used. The step is used up: make the session.
    pub fn right(self) {
        lock(&self.steps.pending).remove(&self.key);
    }

    /// The code is wrong. After [`MAX_SECOND_STEP_TRIES`] of them the step ends. A failed try for the limiter too.
    pub fn wrong(self) {
        let mut pending = lock(&self.steps.pending);
        if let Some(entry) = pending.get_mut(&self.key) {
            entry.tries += 1;
            if entry.tries >= self.steps.options.max_tries {
                pending.remove(&self.key);
            }
        }
        drop(pending); // the drop of `self` locks again
    }
}

impl Drop for StepCheck<'_> {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.steps.pending).get_mut(&self.key) {
            entry.busy = false;
        }
    }
}
