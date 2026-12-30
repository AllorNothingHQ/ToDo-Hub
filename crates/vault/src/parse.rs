//! Finds the checkboxes of one note.

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::write::Target;

/// One checkbox. A task is recognized by its note, heading, text and position among equal lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The note's path in the vault, with forward slashes.
    pub note: String,
    /// The heading above it, empty before the first one.
    pub heading: String,
    /// What follows the box on the task's line.
    pub text: String,
    /// Which of the equal lines it is, ticked ones counted, from 0.
    pub position: u32,
    /// How many equal lines there are.
    pub count: u32,
    pub open: bool,
    /// The texts of the task lines before and after it in the note.
    pub near: (String, String),
}

impl Task {
    pub fn target(&self) -> Target {
        Target {
            note: self.note.clone(),
            heading: self.heading.clone(),
            text: self.text.clone(),
            position: self.position,
            count: self.count,
            near: (self.count > 1).then(|| self.near.clone()),
        }
    }
}

pub(crate) struct Found {
    pub task: Task,
    /// Where the box starts, `[`.
    pub at: usize,
}

/// Where the Markdown starts: after a byte order mark and the frontmatter.
fn body(content: &str) -> usize {
    let start = content.len() - content.strip_prefix('\u{feff}').unwrap_or(content).len();
    let mut lines = content[start..].split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else {
        return start;
    };
    let mut end = start + first.len();
    for line in lines {
        end += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return end;
        }
    }
    start
}

/// The heading's words: without `#` marks or the line that underlines it.
fn heading_text(source: &str) -> String {
    let line = source.lines().next().unwrap_or_default().trim();
    let line = line.trim_start_matches('>').trim_start();
    if !line.starts_with('#') {
        return line.to_owned();
    }
    let words = line.trim_start_matches('#').trim();
    let open = words.trim_end_matches('#');
    if open.is_empty() || open.ends_with([' ', '\t']) {
        open.trim_end().to_owned()
    } else {
        words.to_owned()
    }
}

fn line_end(content: &str, at: usize) -> usize {
    content[at..].find('\n').map_or(content.len(), |i| at + i)
}

pub(crate) fn find(note: &str, content: &str) -> Vec<Found> {
    let offset = body(content);
    let markdown = &content[offset..];
    let mut found = Vec::new();
    let mut heading = String::new();
    let mut seen: HashMap<(String, String), u32> = HashMap::new();
    let parser = Parser::new_ext(markdown, Options::ENABLE_TASKLISTS).into_offset_iter();
    for (event, range) in parser {
        let range: Range<usize> = offset + range.start..offset + range.end;
        match event {
            Event::Start(Tag::Heading { .. }) => heading = heading_text(&content[range]),
            Event::End(TagEnd::Heading(_)) => {}
            Event::TaskListMarker(ticked) => {
                // The box as written, so that a tick can never hit anything else.
                let marker = &content[range.clone()];
                if !matches!(marker, "[ ]" | "[x]" | "[X]") {
                    continue;
                }
                let text = content[range.end..line_end(content, range.end)].trim();
                let position = seen.entry((heading.clone(), text.to_owned())).or_default();
                found.push(Found {
                    task: Task {
                        note: note.to_owned(),
                        heading: heading.clone(),
                        text: text.to_owned(),
                        position: *position,
                        count: 0,
                        open: !ticked,
                        near: Default::default(),
                    },
                    at: range.start,
                });
                *position += 1;
            }
            _ => {}
        }
    }
    let texts: Vec<String> = found.iter().map(|f| f.task.text.clone()).collect();
    for (i, item) in found.iter_mut().enumerate() {
        let before = i.checked_sub(1).and_then(|j| texts.get(j));
        item.task.near = (
            before.cloned().unwrap_or_default(),
            texts.get(i + 1).cloned().unwrap_or_default(),
        );
        item.task.count = seen[&(item.task.heading.clone(), item.task.text.clone())];
    }
    found
}

/// For each non-blank line, the list items, quotes and code blocks it is in, each as the line it
/// starts on. Line numbers count from 0 and skip `without`.
pub(crate) fn nesting(content: &str, without: Option<usize>) -> Vec<Vec<usize>> {
    content
        .split('\n')
        .zip(owners(content, without, false))
        .enumerate()
        .filter(|(line, (text, _))| {
            without != Some(*line) && !text.trim_matches(['>', ' ', '\t', '\r']).is_empty()
        })
        .map(|(_, (_, owners))| owners)
        .collect()
}

/// The first line of the item that holds the item starting on `line`.
pub(crate) fn parent(content: &str, line: usize) -> Option<usize> {
    let owners = owners(content, None, true).into_iter().nth(line)?;
    (owners.last() == Some(&line))
        .then(|| owners.iter().rev().nth(1).copied())
        .flatten()
}

/// For each line, the first lines of the items, quotes and code blocks it is in, outermost first.
fn owners(content: &str, without: Option<usize>, items_only: bool) -> Vec<Vec<usize>> {
    let offset = body(content);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(content.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_of = |at: usize| starts.partition_point(|start| *start <= at) - 1;
    let number = |line: usize| line - usize::from(without.is_some_and(|w| line > w));
    let mut inside: Vec<Vec<usize>> = vec![Vec::new(); starts.len()];
    let parser = Parser::new_ext(&content[offset..], Options::ENABLE_TASKLISTS).into_offset_iter();
    for (event, range) in parser {
        if !matches!(
            event,
            Event::Start(Tag::Item | Tag::BlockQuote(_) | Tag::CodeBlock(_))
        ) || (items_only && !matches!(event, Event::Start(Tag::Item)))
        {
            continue;
        }
        let (from, to) = (offset + range.start, offset + range.end);
        // An indented item's range can begin at the end of the line before it.
        let blank = content[from..to].len() - content[from..to].trim_start().len();
        let first = line_of(from + blank);
        // The inserted line itself must hold nothing but itself: mark it as such.
        let owner = if without == Some(first) {
            usize::MAX
        } else {
            number(first)
        };
        let last = line_of(to.saturating_sub(1).max(from));
        for owners in inside.iter_mut().take(last + 1).skip(first) {
            owners.push(owner);
        }
    }
    inside
}

/// Every checkbox of one note, ticked ones too.
pub fn tasks_in(note: &str, content: &str) -> Vec<Task> {
    find(note, content).into_iter().map(|f| f.task).collect()
}
