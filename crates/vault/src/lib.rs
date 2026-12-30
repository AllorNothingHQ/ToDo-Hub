//! Open checkboxes in the Markdown files of an Obsidian vault, and the only two changes ToDo-Hub
//! makes to them: a tick, and one note line under a task. See docs/vault.md.
//!
//! When in doubt, nothing is written.

mod note;
mod parse;
mod scan;
mod write;

pub use note::clean;
pub use parse::{Task, tasks_in};
pub use scan::{DEFAULT_EXCLUDE, Scan, Scanner, Scope, Unread, Why};
pub use write::{
    Edit, Outcome, Target, fingerprint, fingerprint_note, has_note_line, prune_backups, write,
};
