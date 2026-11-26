//! Markdown paragraph sections (`splitNoteSections`) and the HTML comments
//! that never reach a model.

use serde::Serialize;

use super::text::js_trim;

/// One paragraph of a note with its nearest heading (`NoteSection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteSection {
    /// The section's number in the note, from 0.
    pub index: usize,
    /// The nearest ATX heading above it (`Some("")` for a bare `#`).
    pub heading: Option<String>,
    /// The paragraph, trimmed; empty for a heading without one.
    pub text: String,
}

/// Splits Markdown into paragraph sections (`splitNoteSections`): blank lines
/// separate paragraphs except inside fenced code blocks; an ATX heading ends
/// the paragraph before it and becomes the heading of the ones after it; a
/// heading without a paragraph is a section of its own.
#[must_use]
pub fn split_note_sections(body_md: &str) -> Vec<NoteSection> {
    let normalized = normalize_line_breaks(body_md);
    let mut splitter = Splitter::default();
    let mut fence: Option<&'static str> = None;
    for line in normalized.split('\n') {
        if let Some(open) = fence {
            splitter.buffer.push(line);
            let trimmed = js_trim(line);
            if trimmed.starts_with(open) && trimmed.chars().all(|c| matches!(c, '`' | '~')) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = fence_open(line) {
            fence = Some(open);
            splitter.buffer.push(line);
            continue;
        }
        if let Some(heading) = heading_of(line) {
            splitter.flush();
            splitter.flush_heading_only();
            splitter.heading = Some(heading);
            splitter.heading_used = false;
            continue;
        }
        if js_trim(line).is_empty() {
            splitter.flush();
            continue;
        }
        splitter.buffer.push(line);
    }
    splitter.flush();
    splitter.flush_heading_only();
    splitter.sections
}

#[derive(Debug)]
struct Splitter<'a> {
    sections: Vec<NoteSection>,
    heading: Option<String>,
    heading_used: bool,
    buffer: Vec<&'a str>,
}

impl Default for Splitter<'_> {
    fn default() -> Self {
        Self {
            sections: Vec::new(),
            heading: None,
            heading_used: true,
            buffer: Vec::new(),
        }
    }
}

impl Splitter<'_> {
    fn flush(&mut self) {
        let joined = self.buffer.join("\n");
        self.buffer.clear();
        let text = js_trim(&joined);
        if text.is_empty() {
            return;
        }
        self.sections.push(NoteSection {
            index: self.sections.len(),
            heading: self.heading.clone(),
            text: text.to_owned(),
        });
        self.heading_used = true;
    }

    fn flush_heading_only(&mut self) {
        if self.heading.is_some() && !self.heading_used {
            self.sections.push(NoteSection {
                index: self.sections.len(),
                heading: self.heading.clone(),
                text: String::new(),
            });
        }
    }
}

/// `text.replace(/\r\n?/g, '\n')`.
fn normalize_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            chars.next_if_eq(&'\n');
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// The opening of a fenced code block, `` /^ {0,3}(`{3,}|~{3,})/ ``: its first
/// three characters, which its closing line must start with.
fn fence_open(line: &str) -> Option<&'static str> {
    let spaces = line.bytes().take_while(|&byte| byte == b' ').count();
    if spaces > 3 {
        return None;
    }
    let rest = &line[spaces..];
    if rest.starts_with("```") {
        Some("```")
    } else if rest.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

/// An ATX heading's text, as `/^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t#]*$/`
/// reads it: up to three spaces, one to six `#`, then either nothing but
/// spaces, tabs and `#`, or a space or tab and the text, without the closing
/// spaces, tabs and `#` (and trimmed). The text cannot hold U+2028 or U+2029,
/// which `.` does not match. More than six `#` followed by text is no
/// heading, and neither is `#tag`.
fn heading_of(line: &str) -> Option<String> {
    let spaces = line.bytes().take_while(|&byte| byte == b' ').count();
    if spaces > 3 {
        return None;
    }
    let after = &line[spaces..];
    let hashes = after.bytes().take_while(|&byte| byte == b'#').count();
    if hashes == 0 {
        return None;
    }
    let rest = &after[hashes.min(6)..];
    let closing = |c: char| matches!(c, ' ' | '\t' | '#');
    let blank = rest
        .bytes()
        .take_while(|&byte| byte == b' ' || byte == b'\t')
        .count();
    if blank > 0 {
        let text = rest[blank..].trim_end_matches(closing);
        if !text.contains(['\u{2028}', '\u{2029}']) {
            return Some(js_trim(text).to_owned());
        }
    }
    rest.chars().all(closing).then(String::new)
}

/// Drops HTML comments (`/<!--[\s\S]*?(?:-->|$)/g`): rendered Markdown does
/// not show them, so they are never sent. A comment that is never closed
/// hides the rest of the text.
pub(super) fn strip_html_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let inside = &rest[start + 4..];
        match inside.find("-->") {
            Some(end) => rest = &inside[end + 3..],
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}
