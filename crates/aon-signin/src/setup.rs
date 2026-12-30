use std::fmt;
use std::sync::Mutex;

use crate::{lock, random, same_text};

/// Wrong codes that are allowed before a new code is made (S-SETUP-5).
pub const MAX_SETUP_TRIES: u32 = 5;

/// Crockford base32: no I, L, O or U.
pub(crate) const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 16 random characters of the Crockford alphabet: 80 bits.
pub(crate) fn random_code() -> String {
    random::<16>().iter().map(|b| char::from(CROCKFORD[usize::from(b & 31)])).collect()
}

/// Shows a normalized code as `XXXX-XXXX-XXXX-XXXX`.
#[must_use]
pub fn display_code(code: &str) -> String {
    if code.len() != 16 || !code.is_ascii() {
        return code.to_owned();
    }
    [&code[..4], &code[4..8], &code[8..12], &code[12..]].join("-")
}

/// S-SETUP-4: upper case, no spaces or dashes, `O` is `0`, `I` and `L` are `1`.
#[must_use]
pub fn normalize_code(input: &str) -> String {
    let upper = input.chars().flat_map(char::to_uppercase);
    upper
        .filter(|c| !matches!(c, ' ' | '\t' | '-'))
        .map(|c| match c {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

/// The one-time code for the first login (S-SETUP-2 to S-SETUP-9). It lives only in memory.
///
/// No method returns the code: it goes only to the callback, which writes it to the log (S-SETUP-3,
/// S-SETUP-8). Tests capture it there. The callback runs while no lock is held.
pub struct SetupCode {
    announce: Box<dyn Fn(&str) + Send + Sync>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    code: Option<String>,
    tries: u32,
    reserved: bool,
}

impl State {
    /// Makes a new code and returns it as it is shown.
    fn renew(&mut self) -> String {
        let code = random_code();
        let shown = display_code(&code);
        *self = Self { code: Some(code), ..Self::default() };
        shown
    }
}

impl fmt::Debug for SetupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetupCode").field("active", &self.active()).finish_non_exhaustive()
    }
}

/// Why [`SetupCode::reserve`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupRefused {
    /// The code is wrong, or none is waiting. A failed try for the limiter.
    Wrong,
    /// Another claim with the right code is running. This is not a wrong try: do not count it.
    Busy,
}

/// Why [`SetupCode::claim`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimError<E> {
    /// See [`SetupRefused::Wrong`].
    Wrong,
    /// See [`SetupRefused::Busy`].
    Busy,
    /// The closure failed. The code stays valid and the try does not count.
    Failed(E),
}

impl fmt::Display for SetupRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Wrong => "the setup code is wrong",
            Self::Busy => "another first-login claim is running",
        })
    }
}

impl std::error::Error for SetupRefused {}

impl<E: fmt::Display> fmt::Display for ClaimError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wrong => SetupRefused::Wrong.fmt(f),
            Self::Busy => SetupRefused::Busy.fmt(f),
            Self::Failed(e) => e.fmt(f),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for ClaimError<E> {}

impl SetupCode {
    /// Holds no code yet: call [`SetupCode::ensure`] to make one. `announce` gets each new code as
    /// `XXXX-XXXX-XXXX-XXXX` and writes it to the log or console, nowhere else (S-SETUP-3).
    pub fn new(announce: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { announce: Box::new(announce), state: Mutex::default() }
    }

    /// Makes and announces a code if none is waiting (S-SETUP-7). Call it at start and on each request while
    /// the first account has no password (read from storage), so a `reset-password` run by another process
    /// gets a new code in this server's log.
    pub fn ensure(&self) {
        let mut state = lock(&self.state);
        let shown = state.code.is_none().then(|| state.renew());
        drop(state);
        if let Some(shown) = shown {
            (self.announce)(&shown);
        }
    }

    /// Reserves the right code for one claim (S-SETUP-9). Check the new password, hash it and save it, then
    /// call [`Reservation::commit`]. A reservation that is dropped without it, also by a panic or a cancelled
    /// request, gives the code back and does not count as a wrong try. While it lives, other claims are
    /// [`SetupRefused::Busy`].
    ///
    /// The fifth wrong try makes and announces a new code (S-SETUP-5).
    ///
    /// # Errors
    /// See [`SetupRefused`].
    pub fn reserve(&self, input: &str) -> Result<Reservation<'_>, SetupRefused> {
        let mut state = lock(&self.state);
        let Some(code) = &state.code else { return Err(SetupRefused::Wrong) };
        if state.reserved {
            return Err(SetupRefused::Busy);
        }
        if same_text(&normalize_code(input), code) {
            state.reserved = true;
            return Ok(Reservation { setup: self, used: false });
        }
        state.tries += 1;
        let shown = (state.tries >= MAX_SETUP_TRIES).then(|| state.renew());
        drop(state);
        if let Some(shown) = shown {
            (self.announce)(&shown);
        }
        Err(SetupRefused::Wrong)
    }

    /// [`SetupCode::reserve`] around a closure that checks the new password (`check_policy`, the repeat
    /// field), hashes it and saves it. The code is used up only if the closure succeeds.
    ///
    /// # Errors
    /// See [`ClaimError`].
    pub fn claim<E>(&self, input: &str, save: impl FnOnce() -> Result<(), E>) -> Result<(), ClaimError<E>> {
        let reserved = self.reserve(input).map_err(|refused| match refused {
            SetupRefused::Wrong => ClaimError::Wrong,
            SetupRefused::Busy => ClaimError::Busy,
        })?;
        save().map_err(ClaimError::Failed)?;
        reserved.commit();
        Ok(())
    }

    /// Tests a code and uses up the right one at once. Prefer [`SetupCode::claim`], which keeps the code when
    /// the password cannot be saved.
    #[must_use]
    pub fn check(&self, input: &str) -> bool {
        self.reserve(input).map(Reservation::commit).is_ok()
    }

    /// Whether a code is waiting to be used.
    #[must_use]
    pub fn active(&self) -> bool {
        lock(&self.state).code.is_some()
    }
}

/// The right code, reserved for one claim. See [`SetupCode::reserve`].
#[derive(Debug)]
#[must_use = "a dropped reservation gives the code back"]
pub struct Reservation<'a> {
    setup: &'a SetupCode,
    used: bool,
}

impl Reservation<'_> {
    /// Uses up the code. Call it after the password is saved.
    pub fn commit(mut self) {
        self.used = true;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.setup.state);
        state.reserved = false;
        if self.used {
            state.code = None;
        }
    }
}
