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

/// Whether a line starts something of its own, so it does not continue the task above it.
fn starts_a_block(line: &str) -> bool {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let numbered = digits > 0 && line[digits..].starts_with(['.', ')']);
    let bullet = ["- ", "* ", "+ "].iter().any(|b| line.starts_with(b));
    let rule = ["---", "***", "___", "==="]
        .iter()
        .any(|r| line.starts_with(r));
    numbered
        || bullet
        || rule
        || matches!(line, "-" | "*" | "+")
        || line.starts_with(['#', '|', '<'])
        || line.starts_with("```")
        || line.starts_with("~~~")
}

/// Puts `- {words}` under the task whose box is at `at`, after the lines that continue the task's
/// own text. `None` if the line does not look as expected.
pub(crate) fn insert(content: &str, at: usize, words: &str) -> Option<String> {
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
        if words.is_empty() || quotes(next) > depth || starts_a_block(words) {
            break;
        }
        after = to;
    }

    let tabbed = prefix.contains('\t')
        || content
            .get(after + 1..)
            .is_some_and(|rest| rest.starts_with(&format!("{prefix}\t")));
    let step = if tabbed {
        "\t".to_owned()
    } else {
        " ".repeat(marker.len() + if gap > 4 { 1 } else { gap })
    };
    // The point before the line's end, so that a last line without one stays without.
    let point = after - usize::from(content[..after].ends_with('\r'));
    let mut out = String::with_capacity(content.len() + words.len() + 16);
    out.push_str(&content[..point]);
    for part in [eol, &prefix, &step, "- ", words] {
        out.push_str(part);
    }
    out.push_str(&content[point..]);
    Some(out)
}
