//! The note line: cleaning what a person typed, and where the line goes.

/// The longest note, in characters.
const LIMIT: usize = 500;

/// One line of plain words: no line breaks or control characters, and nothing that would start a
/// comment or an HTML tag and so hide the rest of the note.
pub fn clean(typed: &str) -> String {
    let spaced: String = typed
        .chars()
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let words = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut chars = words.chars().take(LIMIT).peekable();
    while let Some(c) = chars.next() {
        if c == '<'
            && chars
                .peek()
                .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, '!' | '?' | '/'))
        {
            // A typed backslash would escape ours and leave the tag open.
            while out.ends_with('\\') {
                out.pop();
            }
            out.push('\\');
        }
        out.push(c);
        if c == '%' && chars.peek() == Some(&'%') {
            out.push(' ');
        }
    }
    out
}

/// The line without quote marks and indent.
fn unquoted(line: &str) -> &str {
    line.trim_start_matches(['>', ' ', '\t'])
}

fn quotes(line: &str) -> usize {
    line.chars()
        .take_while(|c| matches!(c, '>' | ' ' | '\t'))
        .filter(|c| *c == '>')
        .count()
}

/// What stands after a list marker, if the line starts with one: `-`, `*`, `+`, or a number with
/// `.` or `)`.
fn list_item(line: &str) -> Option<(&str, &str)> {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let end = match line[digits..].chars().next()? {
        '-' | '*' | '+' if digits == 0 => 1,
        '.' | ')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    let (marker, rest) = line.split_at(end);
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some((marker, rest))
}

/// The tags that can end a paragraph, as CommonMark lists them. Others, like `<mark>`, are text.
const BLOCK_TAGS: &str = "address article aside base basefont blockquote body caption center col \
colgroup dd details dialog dir div dl dt fieldset figcaption figure footer form frame frameset h1 \
h2 h3 h4 h5 h6 head header hr html iframe legend li link main menu menuitem nav noframes ol \
optgroup option p param pre script search section source style summary table tbody td textarea \
tfoot th thead title tr track ul";

/// Whether a line starts something of its own, so it does not continue the task above it. As
/// CommonMark has it: only some things can interrupt a line of text. A line indented less than the
/// task's text (`outer`) is the next item of a list whatever its number.
fn starts_a_block(line: &str, outer: bool) -> bool {
    let item = list_item(line).is_some_and(|(marker, rest)| {
        outer || (!rest.trim().is_empty() && matches!(marker, "-" | "*" | "+" | "1." | "1)"))
    });
    let marks: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    let rule = ['-', '*', '_', '=']
        .iter()
        .any(|m| marks.len() >= 3 && marks.chars().all(|c| c == *m));
    let level = line.len() - line.trim_start_matches('#').len();
    let heading =
        (1..=6).contains(&level) && matches!(line[level..].chars().next(), None | Some(' '));
    let html = line.strip_prefix('<').is_some_and(|rest| {
        let tag = rest.strip_prefix('/').unwrap_or(rest);
        let word: String = tag
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        let word = word.to_ascii_lowercase();
        rest.starts_with(['!', '?']) || BLOCK_TAGS.split(' ').any(|t| t == word)
    });
    item || rule
        || heading
        || html
        || line.starts_with('|')
        || line.starts_with("```")
        || line.starts_with("~~~")
}

/// How far to the right `text` reaches, a tab going to the next fourth column.
fn columns(text: &str) -> usize {
    text.chars()
        .fold(0, |n, c| if c == '\t' { n + 4 - n % 4 } else { n + 1 })
}

/// The indent of the first line below the task's text, if that line belongs to the task.
fn child_indent<'a>(below: &'a str, prefix: &str, content: usize) -> Option<&'a str> {
    let line = below
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .find(|line| !unquoted(line).is_empty())?;
    let indent = &line[..line.len() - unquoted(line).len()];
    let start = columns(prefix) + content;
    (columns(indent) >= start && columns(indent) < start + 4)
        .then(|| indent.strip_prefix(prefix))
        .flatten()
}

/// Puts `- {words}` under the task whose box is at `at`, after the lines that continue the task's
/// own text. Returns the new content and the new line's number from 0. `None` if the task's line
/// does not look as expected.
pub(crate) fn insert(content: &str, at: usize, words: &str) -> Option<(String, usize)> {
    let start = content[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = content[at..].find('\n').map_or(content.len(), |i| at + i);
    let line = content[start..end].trim_end_matches('\r');
    let start = start
        + if content[start..].starts_with('\u{feff}') {
            3
        } else {
            0
        };
    let line = line.trim_start_matches('\u{feff}');

    // The list marker is the last word before the box.
    let before = content.get(start..at)?;
    let trimmed = before.trim_end_matches([' ', '\t']);
    let marker_at = trimmed.rfind([' ', '\t', '>']).map_or(0, |i| i + 1);
    let marker = &trimmed[marker_at..];
    let gap = before.len() - trimmed.len();
    if marker.is_empty() || gap == 0 {
        return None;
    }
    let prefix: String = trimmed[..marker_at]
        .chars()
        .map(|c| if matches!(c, '>' | '\t') { c } else { ' ' })
        .collect();

    let eol =
        if content[..end].ends_with('\r') || (end == content.len() && content.contains("\r\n")) {
            "\r\n"
        } else {
            "\n"
        };

    let marker_column = columns(&trimmed[..marker_at]);
    let spaced = columns(before) - columns(trimmed);
    let column = if spaced > 4 {
        columns(trimmed) - marker_column + 1
    } else {
        columns(before) - marker_column
    };

    // Skip what continues the task's text.
    let depth = quotes(line);
    let mut after = end;
    while after < content.len() {
        let from = after + 1;
        if from >= content.len() {
            break;
        }
        let to = content[from..]
            .find('\n')
            .map_or(content.len(), |i| from + i);
        let next = content[from..to].trim_end_matches('\r');
        let words = unquoted(next);
        let indent = next.len() - words.len();
        let outer = columns(&next[..indent]) < columns(&prefix) + column;
        if words.is_empty() || quotes(next) > depth || starts_a_block(words, outer) {
            break;
        }
        after = to;
    }

    let below = content.get(after + 1..).unwrap_or_default();
    // Beside what is already under the task, so that it stays under the task and not the note.
    let step = match child_indent(below, &prefix, column) {
        Some(indent) => indent.to_owned(),
        None if prefix.contains('\t') => "\t".to_owned(),
        None => " ".repeat(column),
    };
    // The point before the line's end, so that a last line without one stays without.
    let point = after - usize::from(content[..after].ends_with('\r'));
    let mut out = String::with_capacity(content.len() + words.len() + 16);
    out.push_str(&content[..point]);
    for part in [eol, &prefix, &step, "- ", words] {
        out.push_str(part);
    }
    out.push_str(&content[point..]);
    let number = content[..point].matches('\n').count() + 1;
    Some((out, number))
}
