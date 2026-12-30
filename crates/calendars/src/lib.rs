//! Read-only calendars: reading appointments, placing them on days, and fetching them by CalDAV.
//! See docs/calendars.md.

mod dav;
mod expand;
#[cfg(feature = "test-server")]
pub mod fake;
mod fetch;
mod ics;
mod rules;
mod zones;

pub use dav::{Client, Error};
pub use expand::{Occurrence, occurrences};
pub use fetch::{Event, Fetched, Found, Known, MAX_CALENDARS, Read, fetch, look};
pub use ics::{Instance, Record, When, parse, safe_link};
pub use rules::Rules;
