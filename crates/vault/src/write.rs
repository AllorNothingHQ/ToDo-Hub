//! The one way a note is changed: read it again, find the line, change that one thing, check the
//! result, keep the old version and replace the file in one step.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::note::{clean, insert};
use crate::parse::{Task, find, nesting, parent, tasks_in};
use crate::scan::{MAX_SIZE, Scope, Why, read_note, resolve};

/// How long old versions are kept.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The line to change, as this computer's own scan saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub note: String,
    pub heading: String,
    pub text: String,
    pub position: u32,
    pub count: u32,
    /// For equal lines: the task lines around it, which must still be there.
    pub near: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum Edit {
    /// `[ ]` becomes `[x]`.
    Tick,
    /// One indented line under the task, without its `- `.
    Note(String),
}

impl Edit {
    /// "Note 2027-01-05: words", with the words cleaned.
    pub fn note(date: &str, typed: &str) -> Self {
        Self::Note(format!("Note {}: {}", clean(date), clean(typed)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The note says what was asked for.
    Done,
    /// The line is gone or no longer unique. Nothing was written.
    Changed,
    /// Somebody is at the note right now. Nothing was written; try again.
    Busy,
    /// The note cannot be written. Nothing was.
    Refused(Why),
}

/// Tells two versions of a note apart. FNV-1a: it has to stay the same between runs.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The fingerprint of a note as it is now.
pub fn fingerprint_note(root: &Path, scope: &Scope, note: &str) -> Option<u64> {
    let path = resolve(root, scope, note)?;
    let metadata = std::fs::metadata(&path).ok()?;
    let content = read_note(&path, &metadata).ok()?;
    Some(fingerprint(content.as_bytes()))
}

/// Whether the target's task has `- {words}` as a line below it, before the next task.
pub fn has_note_line(root: &Path, scope: &Scope, target: &Target, words: &str) -> bool {
    let Some(path) = resolve(root, scope, &target.note) else {
        return false;
    };
    let line = format!("- {words}");
    std::fs::metadata(&path)
        .ok()
        .and_then(|metadata| read_note(&path, &metadata).ok())
        .is_some_and(|content| {
            let found = find(&target.note, &content);
            let Some(own) = found.iter().position(|f| {
                f.task.heading == target.heading
                    && f.task.text == target.text
                    && f.task.position == target.position
            }) else {
                return false;
            };
            let from = found[own].at;
            let to = found.get(own + 1).map_or(content.len(), |next| next.at);
            content[from..to]
                .lines()
                .skip(1)
                .any(|l| l.trim_start_matches(['>', ' ', '\t']) == line)
        })
}

/// The new content, or what to answer instead. `old` is valid UTF-8.
fn change(note: &str, old: &str, target: &Target, edit: &Edit) -> Result<String, Outcome> {
    let found = find(note, old);
    let line = found
        .iter()
        .find(|f| {
            f.task.heading == target.heading
                && f.task.text == target.text
                && f.task.position == target.position
        })
        .filter(|f| f.task.count == target.count)
        .filter(|f| target.near.as_ref().is_none_or(|near| *near == f.task.near))
        .ok_or(Outcome::Changed)?;
    // The number of the line a note adds.
    let mut added = 0;
    let (new, expected) = match edit {
        Edit::Tick => {
            if !line.task.open {
                return Err(Outcome::Done);
            }
            let mut new = old.to_owned();
            new.replace_range(line.at + 1..line.at + 2, "x");
            let mut expected: Vec<Task> = found.iter().map(|f| f.task.clone()).collect();
            for task in &mut expected {
                if task.heading == target.heading
                    && task.text == target.text
                    && task.position == target.position
                {
                    task.open = false;
                }
            }
            (new, expected)
        }
        Edit::Note(words) => {
            if words
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(Outcome::Changed);
            }
            let (new, number) = insert(old, line.at, words).ok_or(Outcome::Changed)?;
            added = number;
            let same = found.iter().map(|f| f.task.clone()).collect();
            (new, same)
        }
    };
    // Checked apart from how it was built: the boxes are as expected, and only that much changed.
    let lines = |text: &str| text.split('\n').count();
    let size_fits = match edit {
        Edit::Tick => new.len() == old.len() && lines(&new) == lines(old),
        Edit::Note(_) => lines(&new) == lines(old) + 1,
    };
    if tasks_in(note, &new) != expected || !size_fits {
        return Err(Outcome::Refused(Why::NoPlace));
    }
    // Byte for byte: one `x` in the box, or one inserted run and nothing else.
    let same = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let exact = match edit {
        Edit::Tick => {
            same == line.at + 1 && old.as_bytes()[same + 1..] == new.as_bytes()[same + 1..]
        }
        Edit::Note(_) => new
            .len()
            .checked_sub(old.len())
            .is_some_and(|added| old.as_bytes()[same..] == new.as_bytes()[same + added..]),
    };
    if !exact {
        return Err(Outcome::Refused(Why::NoPlace));
    }
    // Every line stays where it was in the lists, none ends up under the new note, and the note
    // is directly under its own task.
    let own_line = old[..line.at].matches('\n').count();
    if matches!(edit, Edit::Note(_))
        && (nesting(old, None) != nesting(&new, Some(added))
            || parent(&new, added) != Some(own_line))
    {
        return Err(Outcome::Refused(Why::NoPlace));
    }
    Ok(new)
}

/// Opens the note and, on Windows, keeps other programs from writing to it until the handle drops.
fn hold(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Others may read, and the file may be replaced, but not written.
        options.share_mode(0x1 | 0x4);
    }
    options.open(path)
}

fn read_all(file: &mut File) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_SIZE + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn save(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(content)?;
    file.sync_all()
}

fn since_1970() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// Keeps the old version in the app's data folder.
fn back_up(folder: &Path, note: &str, content: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let name = note.rsplit('/').next().unwrap_or("note.md");
    let short: String = name.chars().take(80).collect();
    let path = folder.join(format!(
        "{}-{:016x}-{short}",
        since_1970(),
        fingerprint(note.as_bytes())
    ));
    save(&path, content)?;
    Ok(path)
}

/// Temporary files a stopped write left beside the note, a day or more ago.
fn remove_leftovers(note: &Path) {
    let Some(Ok(entries)) = note.parent().map(std::fs::read_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(|name| {
            name.strip_prefix(".todo-hub-")
                .and_then(|rest| rest.strip_suffix(".tmp"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT / 30));
        if ours && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Removes copies older than 30 days.
pub fn prune_backups(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Makes one change to one note. `quiet`: how long the note must have been left alone. `journal`
/// gets the fingerprints before and after, just before the file is replaced; `false` stops it.
pub fn write(
    root: &Path,
    scope: &Scope,
    target: &Target,
    edit: &Edit,
    backups: &Path,
    quiet: Duration,
    mut journal: impl FnMut(u64, u64) -> bool,
) -> Outcome {
    let Some(path) = resolve(root, scope, &target.note) else {
        return Outcome::Changed;
    };
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Err(error) if error.kind() != ErrorKind::NotFound => return Outcome::Busy,
        _ => return Outcome::Changed,
    };
    if metadata.permissions().readonly() {
        return Outcome::Refused(Why::Locked);
    }
    let recent = metadata
        .modified()
        .is_ok_and(|at| at.elapsed().map_or(true, |age| age < quiet));
    let old = match read_note(&path, &metadata) {
        Ok(old) => old,
        Err(Why::Locked) => return Outcome::Busy,
        Err(why) => return Outcome::Refused(why),
    };
    // A note somebody is saving may be half there: judge it once it is left alone.
    let new = match change(&target.note, &old, target, edit) {
        Err(Outcome::Done) => return Outcome::Done,
        _ if recent && !quiet.is_zero() => return Outcome::Busy,
        Ok(new) => new,
        Err(outcome) => return outcome,
    };
    let Ok(copy) = back_up(backups, &target.note, old.as_bytes()) else {
        return Outcome::Busy;
    };
    remove_leftovers(&path);

    // Next to the note, so that the rename is one step. Not `.md`, so nothing takes it for a note.
    let temporary = path.with_file_name(format!(".todo-hub-{}.tmp", since_1970()));
    let outcome = replace(&path, &temporary, &old, &new, &mut journal);
    if outcome != Outcome::Done {
        let _ = std::fs::remove_file(&temporary);
        let _ = std::fs::remove_file(&copy);
    }
    outcome
}

fn replace(
    path: &Path,
    temporary: &Path,
    old: &str,
    new: &str,
    journal: &mut impl FnMut(u64, u64) -> bool,
) -> Outcome {
    let written = save(temporary, new.as_bytes())
        .and_then(|()| std::fs::set_permissions(temporary, std::fs::metadata(path)?.permissions()));
    if written.is_err() || !journal(fingerprint(old.as_bytes()), fingerprint(new.as_bytes())) {
        return Outcome::Busy;
    }
    // Held until the new version is in place, and compared once more.
    let Ok(mut held) = hold(path) else {
        return Outcome::Busy;
    };
    if !read_all(&mut held).is_ok_and(|now| now == old.as_bytes()) {
        return Outcome::Busy;
    }
    match std::fs::rename(temporary, path) {
        Ok(()) => Outcome::Done,
        Err(_) => Outcome::Busy,
    }
}
