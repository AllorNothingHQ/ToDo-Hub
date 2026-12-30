//! Read-only calendars: reading appointments, placing them on days, and fetching them by CalDAV.
//! See docs/calendars.md.

mod expand;
mod ics;
mod zones;

pub use expand::{Occurrence, occurrences};
pub use ics::{Instance, Record, When, parse, safe_link};
