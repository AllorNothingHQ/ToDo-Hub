//! Appointments found in email. A mailbox is opened read only; every mail in it is treated as
//! written by a stranger. See docs/mail.md.

mod booking;
#[cfg(feature = "test-server")]
pub mod fake;
mod finds;
mod html;
mod imap;
mod message;
mod text;

pub use finds::{
    Choice, Find, KEPT, Kind, PER_MAILBOX, PER_SENDER, Shown, State, find_id, merge, review, shown,
    still_coming,
};
pub use imap::{Cursor, Error, FETCH_LIMIT, Rules, Session, Source, read_folder};
pub use message::read;
