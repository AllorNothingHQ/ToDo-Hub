//! Which notes are read, and reading them without harm.

use std::collections::HashMap;
use std::fs::Metadata;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::parse::{Task, tasks_in};

/// Larger notes are left alone.
pub(crate) const MAX_SIZE: u64 = 2 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

/// Folders nobody keeps tasks in. Folders starting with a dot are always left out.
pub const DEFAULT_EXCLUDE: [&str; 4] = [".obsidian", ".trash", ".claude", "_Templates"];

/// Which folders are read. Paths are inside the vault, with forward slashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Only these folders. Empty: the whole vault.
    pub include: Vec<String>,
    /// Never these. A name alone matches a folder of that name anywhere.
    pub exclude: Vec<String>,
}

impl Default for Scope {
    fn default() -> Self {
        Self::new("", "")
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            line.trim()
                .replace('\\', "/")
                .trim_matches('/')
                .to_lowercase()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// Whether `folders` starts with the folders of `path`.
fn under(folders: &[String], path: &str) -> bool {
    let mut folders = folders.iter();
    path.split('/')
        .all(|part| folders.next().is_some_and(|f| f == part))
}

impl Scope {
    /// One folder per line. The default exclusions always apply.
    pub fn new(include: &str, exclude: &str) -> Self {
        let mut all = lines(exclude);
        all.extend(DEFAULT_EXCLUDE.map(str::to_lowercase));
        Self {
            include: lines(include),
            exclude: all,
        }
    }

    fn excludes(&self, folders: &[String]) -> bool {
        folders.iter().any(|f| f.starts_with('.'))
            || self.exclude.iter().any(|entry| {
                let entry = entry.to_lowercase();
                if entry.contains('/') {
                    under(folders, &entry)
                } else {
                    folders.contains(&entry)
                }
            })
    }

    fn wants(&self, folders: &[String]) -> bool {
        !self.excludes(folders)
            && (self.include.is_empty() || self.include.iter().any(|i| under(folders, i)))
    }

    /// Whether this folder, or one below it, can hold a wanted note.
    fn enters(&self, folders: &[String]) -> bool {
        !self.excludes(folders)
            && (self.wants(folders)
                || self.include.iter().any(|entry| {
                    let parts: Vec<&str> = entry.split('/').collect();
                    folders.iter().zip(&parts).all(|(f, p)| f == p)
                }))
    }
}

/// Why a note was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Held by another program, or not allowed.
    Locked,
    /// Only in the cloud; reading it would download it.
    Cloud,
    TooLarge,
    NotUtf8,
    /// A line added there would change what the lines around it belong to.
    NoPlace,
}

impl Why {
    pub fn words(self) -> &'static str {
        match self {
            Self::Locked => "cannot be opened",
            Self::Cloud => "only in the cloud",
            Self::TooLarge => "too large",
            Self::NotUtf8 => "not UTF-8",
            Self::NoPlace => "no safe place for the line",
        }
    }
}

/// A note or folder that could not be read. Its tasks are unknown, not gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub path: String,
    pub why: Why,
}

impl Unread {
    pub fn covers(&self, note: &str) -> bool {
        note.strip_prefix(&self.path)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    /// Every checkbox, ticked ones too.
    pub tasks: Vec<Task>,
    pub unread: Vec<Unread>,
    /// How many notes were read.
    pub notes: usize,
}

/// A link or junction, which could lead anywhere. Cloud placeholders are not links.
pub(crate) fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
pub(crate) fn in_cloud(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Offline, recall on open, recall on data access.
    metadata.file_attributes() & (0x1000 | 0x0004_0000 | 0x0040_0000) != 0
}

#[cfg(not(windows))]
pub(crate) fn in_cloud(_: &Metadata) -> bool {
    false
}

/// The whole note, or why not.
pub(crate) fn read_note(path: &Path, metadata: &Metadata) -> Result<String, Why> {
    if in_cloud(metadata) {
        return Err(Why::Cloud);
    }
    if metadata.len() > MAX_SIZE {
        return Err(Why::TooLarge);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_SIZE + 1).read_to_end(&mut bytes))
        .map_err(|_| Why::Locked)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(Why::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Why::NotUtf8)
}

struct Cached {
    modified: SystemTime,
    size: u64,
    tasks: Vec<Task>,
}

/// Reads the vault again and again, parsing only the notes that changed.
#[derive(Default)]
pub struct Scanner {
    cache: HashMap<PathBuf, Cached>,
}

impl Scanner {
    /// Fails when the vault folder itself cannot be read: that is not an empty vault.
    pub fn scan(&mut self, root: &Path, scope: &Scope) -> std::io::Result<Scan> {
        let entries = std::fs::read_dir(root)?;
        let mut scan = Scan::default();
        let mut cache = HashMap::new();
        self.folder(entries, &mut Vec::new(), scope, &mut scan, &mut cache)?;
        self.cache = cache;
        Ok(scan)
    }

    fn folder(
        &mut self,
        entries: std::fs::ReadDir,
        folders: &mut Vec<String>,
        scope: &Scope,
        scan: &mut Scan,
        cache: &mut HashMap<PathBuf, Cached>,
    ) -> std::io::Result<()> {
        // Folder names as they are, for paths; lower case for matching.
        for entry in entries {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let relative = folders
                .iter()
                .map(String::as_str)
                .chain([name.as_str()])
                .collect::<Vec<_>>()
                .join("/");
            let lower: Vec<String> = relative.to_lowercase().split('/').map(Into::into).collect();
            let metadata = match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => {
                    scan.unread.push(Unread {
                        path: relative,
                        why: Why::Locked,
                    });
                    continue;
                }
            };
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                if folders.len() < MAX_DEPTH && scope.enters(&lower) {
                    match std::fs::read_dir(entry.path()) {
                        Ok(inner) => {
                            folders.push(name);
                            let read = self.folder(inner, folders, scope, scan, cache);
                            folders.pop();
                            if read.is_err() {
                                scan.unread.push(Unread {
                                    path: relative,
                                    why: Why::Locked,
                                });
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(_) => scan.unread.push(Unread {
                            path: relative,
                            why: Why::Locked,
                        }),
                    }
                }
                continue;
            }
            let is_note = name.to_lowercase().ends_with(".md") && !name.starts_with('.');
            if !is_note || !scope.wants(&lower[..lower.len() - 1]) {
                continue;
            }
            let path = entry.path();
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let cached = match self.cache.remove(&path) {
                Some(c) if c.modified == modified && c.size == metadata.len() => c,
                _ => match read_note(&path, &metadata) {
                    Ok(content) => Cached {
                        modified,
                        size: metadata.len(),
                        tasks: tasks_in(&relative, &content),
                    },
                    Err(why) => {
                        scan.unread.push(Unread {
                            path: relative,
                            why,
                        });
                        continue;
                    }
                },
            };
            scan.notes += 1;
            scan.tasks.extend(cached.tasks.iter().cloned());
            cache.insert(path, cached);
        }
        Ok(())
    }
}

/// The file for a note, only if the path stays inside the vault and in scope, through no link.
pub(crate) fn resolve(root: &Path, scope: &Scope, note: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = note.split('/').collect();
    let plain = |part: &&str| {
        !part.is_empty()
            && !part.starts_with('.')
            // Windows drops a last dot or space, which would name another file.
            && !part.ends_with(['.', ' '])
            && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !part.chars().any(char::is_control)
    };
    let (file, folders) = parts.split_last()?;
    let lower: Vec<String> = folders.iter().map(|f| f.to_lowercase()).collect();
    if !parts.iter().all(plain) || !file.to_lowercase().ends_with(".md") || !scope.wants(&lower) {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in &parts {
        path.push(part);
        if is_link(&std::fs::symlink_metadata(&path).ok()?) {
            return None;
        }
    }
    let inside = path
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?);
    inside.then_some(path)
}
