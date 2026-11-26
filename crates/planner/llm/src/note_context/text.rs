//! The text rules of the note context (`note-context.ts`): invisible
//! characters go, what could open or close a fence is escaped, and the terms
//! a section is ranked by.

use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization;

use super::tables::{is_han, is_hangul, is_letter_or_number};
use crate::redact::tables::{is_default_ignorable, is_js_whitespace};

/// Removes the invisible characters an attacker can hide or smuggle
/// instructions with (`sanitizeUntrustedText`): line breaks become `\n`
/// (`\r\n`, `\r`, U+2028, U+2029, U+0085), default-ignorable code points
/// (zero-width characters, bidirectional controls, the U+E0000 tag
/// characters, variation selectors) are dropped, and the other C0 and C1
/// controls but tab and newline become spaces. Visible text is unchanged.
#[must_use]
pub fn sanitize_untrusted_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\u{2028}' | '\u{2029}' | '\u{0085}' => out.push('\n'),
            '\u{0000}'..='\u{0008}' | '\u{000B}'..='\u{001F}' | '\u{007F}'..='\u{009F}' => {
                out.push(' ');
            }
            c if is_default_ignorable(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// What replaces the fence's element name inside a section.
const QUOTED_FENCE: &str = "quoted-fence-text";

/// XML-escapes untrusted content (`escapeUntrustedContent`): `&` first, so
/// text that was already escaped stays distinguishable, then `<` and `>`
/// with their NFKC look-alikes (fullwidth U+FF1C/U+FF1E, small U+FE64/U+FE65),
/// and the fence's element name ("untrusted" and "document" with any run of
/// whitespace, `_`, `-` or `.` between, in any case) becomes
/// `quoted-fence-text`, so even escaped text cannot imitate a fence.
#[must_use]
pub fn escape_untrusted_content(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' | '\u{FF1C}' | '\u{FE64}' => escaped.push_str("&lt;"),
            '>' | '\u{FF1E}' | '\u{FE65}' => escaped.push_str("&gt;"),
            c => escaped.push(c),
        }
    }
    neutralize_fence_names(&escaped)
}

/// `/untrusted[\s_\-.]*document/giu` → [`QUOTED_FENCE`].
fn neutralize_fence_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (index, _) in text.char_indices() {
        if index < copied {
            continue;
        }
        if let Some(end) = fence_name_at(text, index) {
            out.push_str(&text[copied..index]);
            out.push_str(QUOTED_FENCE);
            copied = end;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn fence_name_at(text: &str, start: usize) -> Option<usize> {
    let mut end = match_folded(text, start, b"untrusted")?;
    for c in text[end..].chars() {
        if is_js_whitespace(c) || matches!(c, '_' | '-' | '.') {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    match_folded(text, end, b"document")
}

/// Whether `c` matches the lowercase ASCII `letter` in a JavaScript regex
/// with the `i` and `u` flags, which compares simple case foldings: the
/// letter's two ASCII cases, U+017F LATIN SMALL LETTER LONG S for `s` and
/// U+212A KELVIN SIGN for `k`.
const fn folds_to(c: char, letter: u8) -> bool {
    if c.is_ascii() {
        return (c as u8).to_ascii_lowercase() == letter;
    }
    (letter == b's' && c == '\u{017F}') || (letter == b'k' && c == '\u{212A}')
}

/// The end of `word` (lowercase ASCII) when `text` spells it at `start`
/// under [`folds_to`].
pub(crate) fn match_folded(text: &str, start: usize, word: &[u8]) -> Option<usize> {
    let mut end = start;
    let mut chars = text[start..].chars();
    for &letter in word {
        let c = chars.next()?;
        if !folds_to(c, letter) {
            return None;
        }
        end += c.len_utf8();
    }
    Some(end)
}

/// A word character of `\b` in a JavaScript regex with the `i` and `u`
/// flags: `[A-Za-z0-9_]` and the two characters that fold into it (U+017F,
/// U+212A).
pub(crate) const fn is_folded_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '\u{017F}' | '\u{212A}')
}

/// JavaScript's `String.prototype.trim`: whitespace and line terminators
/// (`\s`) off both ends.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `text.replace(/\s+/g, ' ')`.
pub(super) fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_whitespace(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// English words too common to rank by.
const STOPWORDS: [&str; 16] = [
    "the", "and", "for", "with", "that", "this", "are", "was", "you", "your", "from", "into",
    "have", "has", "not", "but",
];

/// The most terms one text gives (checked before each token, so a token's
/// Hangul bigrams may pass it).
const MAX_TERMS: usize = 4_000;

/// The deterministic term set a section is ranked by (`noteTerms`): the text
/// in NFKC and lower case, split on every run of characters that are neither
/// letters nor numbers; tokens of one UTF-16 unit are dropped unless they are
/// Han, and so are 16 English stopwords. A token with Hangul also gives its
/// two-character pieces, so "논문을" meets "논문" (there is no Korean
/// stemmer). At most 4,000 tokens' worth.
#[must_use]
pub fn note_terms(text: &str) -> BTreeSet<String> {
    let folded = text.nfkc().collect::<String>().to_lowercase();
    let mut terms = BTreeSet::new();
    for token in folded.split(|c: char| !is_letter_or_number(c)) {
        if terms.len() >= MAX_TERMS {
            break;
        }
        let mut chars = token.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        let one_unit = chars.next().is_none() && first.len_utf16() == 1;
        if one_unit && !is_han(first) {
            continue;
        }
        if STOPWORDS.contains(&token) {
            continue;
        }
        terms.insert(token.to_owned());
        if token.chars().any(is_hangul) {
            let chars: Vec<char> = token.chars().collect();
            for pair in chars.windows(2) {
                terms.insert(pair.iter().collect());
            }
        }
    }
    terms
}

/// How many terms two sets share.
pub(super) fn overlap(left: &BTreeSet<String>, right: &BTreeSet<String>) -> usize {
    let (small, large) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    small.iter().filter(|term| large.contains(*term)).count()
}
