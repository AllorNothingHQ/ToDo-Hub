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
}

impl Task {
    pub fn target(&self) -> Target {
        Target {
            note: self.note.clone(),
            heading: self.heading.clone(),
            text: self.text.clone(),
            position: self.position,
            count: self.count,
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
                    },
                    at: range.start,
                });
                *position += 1;
            }
            _ => {}
        }
    }
    for item in &mut found {
        item.task.count = seen[&(item.task.heading.clone(), item.task.text.clone())];
    }
    found
}

/// Every checkbox of one note, ticked ones too.
pub fn tasks_in(note: &str, content: &str) -> Vec<Task> {
    find(note, content).into_iter().map(|f| f.task).collect()
}
