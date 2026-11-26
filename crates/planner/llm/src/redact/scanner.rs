//! The scanner (`redactWithSpans` of `privacy.ts`, ADR-019): every pattern
//! tries every start of an NFKC copy of the text, boundaries are judged on the
//! original characters, a token glued to an accepted one is found from the
//! accepted end, capped key bodies extend to the end of their run, and
//! overlapping spans become one span of the highest-priority kind.
//!
//! Coordinates: the normalised copy is indexed by character (the reference
//! indexes UTF-16 units; every length the scanner compares is of ASCII text,
//! where the two agree); spans are byte offsets into the original text.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

use super::matcher::Matcher;
use super::patterns::{PATTERNS, Pattern, is_email_delimiter};
use super::tables::{
    is_ascii_word, is_decimal_digit, is_default_ignorable, is_digit, is_js_whitespace,
    is_original_word, is_super_sub_digit, is_word_run,
};
use super::{RedactionCount, RedactionKind, RedactionSpan};

/// One character of the original text.
#[derive(Debug, Clone, Copy)]
struct OriginalChar {
    /// Its byte offset.
    start: usize,
    value: char,
    /// Left out of the normalised copy: a default-ignorable character, or a
    /// whitespace character after the first of its run.
    stripped: bool,
}

impl OriginalChar {
    const fn end(&self) -> usize {
        self.start + self.value.len_utf8()
    }
}

/// A capped key body that the union stage extends to the end of its run.
#[derive(Debug, Clone, Copy)]
struct Extension {
    start: usize,
    end: usize,
    kind: RedactionKind,
}

/// The text, its normalised copy and the maps between them.
struct Scanner<'t> {
    text: &'t str,
    /// NFKC per character, default-ignorable characters removed, each
    /// whitespace run folded to one space.
    norm: Vec<char>,
    /// Normalised index -> original character index.
    source: Vec<usize>,
    /// Original character index -> its first normalised index (`None` when
    /// stripped).
    first_norm: Vec<Option<usize>>,
    chars: Vec<OriginalChar>,
    steps: Cell<u64>,
}

fn nfkc(c: char, cache: &mut HashMap<char, Vec<char>>) -> &[char] {
    cache
        .entry(c)
        .or_insert_with(|| std::iter::once(c).nfkc().collect())
}

/// Whether any character can produce an ASCII unit (`couldContainMatch`):
/// every pattern needs one, so text without any is returned unchanged.
fn could_contain_match(text: &str) -> bool {
    if text.is_ascii() {
        return true;
    }
    let mut cache = HashMap::new();
    text.chars()
        .any(|c| c.is_ascii() || nfkc(c, &mut cache).iter().any(char::is_ascii))
}

const fn is_boundary_char(c: Option<&OriginalChar>) -> bool {
    match c {
        None => true,
        Some(c) => c.stripped || !is_digit(c.value),
    }
}

fn is_original_word_char(c: Option<&OriginalChar>) -> bool {
    c.is_some_and(|c| !c.stripped && is_original_word(c.value))
}

impl<'t> Scanner<'t> {
    fn new(text: &'t str) -> Self {
        let mut norm = Vec::with_capacity(text.len());
        let mut source = Vec::with_capacity(text.len());
        let mut first_norm = Vec::with_capacity(text.len());
        let mut chars = Vec::with_capacity(text.len());
        let mut cache = HashMap::new();
        let mut in_whitespace_run = false;
        for (start, value) in text.char_indices() {
            let current = chars.len();
            // Ignorable first: U+FEFF is both. A stripped character inside a
            // whitespace run leaves the run open.
            if is_default_ignorable(value) {
                chars.push(OriginalChar {
                    start,
                    value,
                    stripped: true,
                });
                first_norm.push(None);
                continue;
            }
            if is_js_whitespace(value) {
                let stripped = in_whitespace_run;
                chars.push(OriginalChar {
                    start,
                    value,
                    stripped,
                });
                if stripped {
                    first_norm.push(None);
                } else {
                    in_whitespace_run = true;
                    first_norm.push(Some(norm.len()));
                    norm.push(' ');
                    source.push(current);
                }
                continue;
            }
            in_whitespace_run = false;
            chars.push(OriginalChar {
                start,
                value,
                stripped: false,
            });
            first_norm.push(Some(norm.len()));
            if value.is_ascii() {
                norm.push(value);
                source.push(current);
            } else {
                for &unit in nfkc(value, &mut cache) {
                    norm.push(unit);
                    source.push(current);
                }
            }
        }
        Self {
            text,
            norm,
            source,
            first_norm,
            chars,
            steps: Cell::new(0),
        }
    }

    fn len(&self) -> usize {
        self.norm.len()
    }

    fn tick(&self) {
        self.steps.set(self.steps.get().saturating_add(1));
    }

    fn matcher(&self) -> Matcher<'_> {
        Matcher::new(&self.norm, &self.steps)
    }

    fn source_at(&self, index: usize) -> Option<usize> {
        self.source.get(index).copied()
    }

    /// `sourceAt(end - 1)`, `None` for `end == 0`.
    fn source_before(&self, end: usize) -> Option<usize> {
        end.checked_sub(1).and_then(|index| self.source_at(index))
    }

    fn original(&self, index: Option<usize>) -> Option<&OriginalChar> {
        index.and_then(|index| self.chars.get(index))
    }

    fn char_boundary(&self, index: Option<usize>) -> bool {
        is_boundary_char(self.original(index))
    }

    /// A digit boundary before `start`, judged on the original characters.
    fn boundary_before(&self, start: usize) -> bool {
        let Some(current) = self.source_at(start) else {
            return true;
        };
        if start > 0 && self.source_at(start - 1) == Some(current) {
            return false;
        }
        self.char_boundary(current.checked_sub(1))
    }

    /// A digit boundary after `end`.
    fn boundary_after(&self, end: usize) -> bool {
        let Some(current) = self.source_before(end) else {
            return true;
        };
        if end < self.len() && self.source_at(end) == Some(current) {
            return false;
        }
        self.char_boundary(Some(current + 1))
    }

    fn starts_on_digit(&self, start: usize) -> bool {
        self.norm.get(start).is_some_and(|&c| is_digit(c))
    }

    /// The digit at `start` comes from an original `Nd` digit, not a folded
    /// footnote marker.
    fn starts_on_original_digit(&self, start: usize) -> bool {
        self.original(self.source_at(start))
            .is_some_and(|c| !c.stripped && is_decimal_digit(c.value))
    }

    fn starts_on_super_sub_digit(&self, start: usize) -> bool {
        self.original(self.source_at(start))
            .is_some_and(|c| !c.stripped && is_super_sub_digit(c.value))
    }

    /// The first position of the digit run at `start`, before `limit`, that
    /// comes from a real `Nd` digit.
    fn first_original_digit_in_run(&self, start: usize, limit: usize) -> Option<usize> {
        let stop = limit.min(self.len());
        let mut index = start;
        while index < stop && is_digit(self.norm[index]) {
            self.tick();
            if self.starts_on_original_digit(index) {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    /// Original byte offset -> the normalised position of the character that
    /// starts there.
    fn to_normalized(&self, original_start: usize) -> Option<usize> {
        let index = self
            .chars
            .binary_search_by_key(&original_start, |c| c.start)
            .ok()?;
        self.first_norm.get(index).copied().flatten()
    }

    /// `\b` before `start` on the original characters.
    fn word_boundary_before(&self, start: usize) -> bool {
        let Some(current) = self.source_at(start) else {
            if self.chars.is_empty() {
                return false;
            }
            let index = if start == 0 { 0 } else { self.chars.len() - 1 };
            return is_original_word_char(self.chars.get(index));
        };
        if start > 0 && self.source_at(start - 1) == Some(current) {
            return false;
        }
        is_original_word_char(self.original(current.checked_sub(1)))
            != is_original_word_char(self.chars.get(current))
    }

    /// `\b` after `end` on the original characters.
    fn word_boundary_after(&self, end: usize) -> bool {
        if end == 0 {
            return is_original_word_char(self.chars.first());
        }
        let Some(current) = self.source_before(end) else {
            return is_original_word_char(self.chars.last());
        };
        if end < self.len() && self.source_at(end) == Some(current) {
            return false;
        }
        is_original_word_char(self.chars.get(current))
            != is_original_word_char(self.chars.get(current + 1))
    }

    /// `(?<![\w+])` on the original characters.
    fn not_word_plus_before(&self, start: usize) -> bool {
        let Some(current) = self.source_at(start) else {
            return true;
        };
        if start > 0 && self.source_at(start - 1) == Some(current) {
            return false;
        }
        let Some(previous) = self.original(current.checked_sub(1)) else {
            return true;
        };
        if is_plus(previous.value) {
            return false;
        }
        if previous.stripped {
            // `+<format char>82 ...`: the stripped character must not let a
            // lower-priority 82-prefix pattern claim an inner span.
            let before = self.chars[..current].iter().rev().find(|c| !c.stripped);
            return !before.is_some_and(|c| is_plus(c.value));
        }
        !is_original_word_char(Some(previous))
    }

    fn original_word_at(&self, index: Option<usize>) -> bool {
        is_original_word_char(self.original(index))
    }

    /// A stripped character right after `end` is an original word boundary.
    fn stripped_boundary_after(&self, end: usize) -> bool {
        self.source_before(end)
            .and_then(|current| self.chars.get(current + 1))
            .is_some_and(|c| c.stripped)
    }

    /// The email's lookbehind: the start of the text or a delimiter before.
    fn email_lookbehind(&self, start: usize) -> bool {
        start == 0 || is_email_delimiter(self.norm[start - 1])
    }

    /// The raw sticky match of a pattern at `start`, with the email's
    /// lookbehind.
    fn raw_match(&self, pattern: &Pattern, start: usize) -> Option<usize> {
        if pattern.email_lookbehind && !self.email_lookbehind(start) {
            return None;
        }
        self.matcher()
            .sticky(&pattern.body, start)
            .filter(|&end| end > start)
    }

    fn matches_shape(&self, pattern: &Pattern, start: usize, end: usize) -> bool {
        self.matcher().exact(&pattern.body, start, end)
    }

    /// A word-boundary match may end on a non-word separator (`sk-key-`) or
    /// run across a stripped character: walk back to the boundary
    /// `\b` would have given, never dropping part of the token.
    fn trimmed_word_end(&self, pattern: &Pattern, start: usize, raw_end: usize) -> Option<usize> {
        let at_cap = raw_end - start >= pattern.max_length;
        let mut end = raw_end;
        let mut crossed_word = false;
        while end > start {
            self.tick();
            if self.word_boundary_after(end) {
                if !crossed_word {
                    return Some(end);
                }
                if !at_cap
                    && self.stripped_boundary_after(end)
                    && self.matches_shape(pattern, start, end)
                {
                    return Some(end);
                }
            }
            if self.original_word_at(self.source_before(end)) {
                crossed_word = true;
                if at_cap {
                    return None;
                }
            }
            end -= 1;
        }
        None
    }

    fn count_digits(&self, start: usize, end: usize) -> usize {
        self.norm[start..end]
            .iter()
            .filter(|&&c| is_digit(c))
            .count()
    }

    fn below_min_digits(&self, pattern: &Pattern, start: usize, end: usize) -> bool {
        pattern
            .min_digits
            .is_some_and(|min| self.count_digits(start, end) < min)
    }

    /// A shorter end must not split a glyph, must pass the boundary and must
    /// match the whole shape.
    fn accepted_shorter_end(&self, pattern: &Pattern, start: usize, end: usize) -> bool {
        if end <= start {
            return false;
        }
        let last = self.source_before(end);
        if last.is_some() && end < self.len() && self.source_at(end) == last {
            return false;
        }
        if !self.boundary_after(end) || self.below_min_digits(pattern, start, end) {
            return false;
        }
        !pattern.exact || self.matches_shape(pattern, start, end)
    }

    /// The longest end at or before `raw_end` that passes the digit boundary
    /// (after the lookahead retry, which may find a longer one).
    fn shorter_end_after(&self, pattern: &Pattern, start: usize, raw_end: usize) -> Option<usize> {
        if pattern.shorter_end {
            let candidate = self.matcher().first_end(&pattern.body, start, &mut |end| {
                !self.norm.get(end).is_some_and(|&c| is_digit(c))
            });
            if let Some(end) = candidate
                && end > raw_end
                && self.accepted_shorter_end(pattern, start, end)
            {
                return Some(end);
            }
        }
        if !pattern.exact {
            return None;
        }
        (start + 1..=raw_end).rev().find(|&end| {
            self.tick();
            // A match ends on a digit or a closing parenthesis.
            let last = self.norm[end - 1];
            (is_digit(last) || last == ')') && self.accepted_shorter_end(pattern, start, end)
        })
    }

    fn start_allowed(&self, pattern: &Pattern, start: usize, adjacent: bool) -> bool {
        let digit_start = pattern.digit_boundary.is_some_and(|b| b.at_start());
        if !adjacent && digit_start && !self.boundary_before(start) {
            return false;
        }
        // A digit pattern must not begin on a marker that only folds to a
        // digit (①, ⑳); a super/subscript digit may, as a whole token of them
        // is a real number.
        if digit_start
            && self.starts_on_digit(start)
            && !self.starts_on_original_digit(start)
            && !self.starts_on_super_sub_digit(start)
        {
            return false;
        }
        if !adjacent && pattern.not_word_plus_before && !self.not_word_plus_before(start) {
            return false;
        }
        if !adjacent && pattern.word_boundary.is_some_and(|b| b.at_start()) {
            return self.word_boundary_before(start);
        }
        true
    }

    /// The raw sticky match at `start` resolved as `resolveEnd` would, used
    /// only to probe an aligned real-digit start.
    fn probe_at(&self, pattern: &Pattern, start: usize) -> Option<usize> {
        let mut end = self.raw_match(pattern, start)?;
        if pattern.word_boundary.is_some_and(|b| b.at_end()) {
            end = self.trimmed_word_end(pattern, start, end)?;
        }
        if pattern.digit_boundary.is_some_and(|b| b.at_end()) && !self.boundary_after(end) {
            end = self.shorter_end_after(pattern, start, end)?;
        }
        if self.below_min_digits(pattern, start, end) {
            return None;
        }
        Some(end)
    }

    /// A raw match resolved to an accepted end by the original-character
    /// rules.
    fn resolve_end(
        &self,
        pattern: &Pattern,
        start: usize,
        raw_end: usize,
        adjacent: bool,
        extensions: Option<&mut Vec<Extension>>,
        allow_continuation: bool,
    ) -> Option<usize> {
        if !self.start_allowed(pattern, start, adjacent) {
            return None;
        }
        let mut end = raw_end;
        if pattern.word_boundary.is_some_and(|b| b.at_end()) {
            let mut trimmed = self.trimmed_word_end(pattern, start, end);
            if trimmed.is_none() && pattern.shorter_word_end {
                let candidate = self.matcher().first_end(&pattern.body, start, &mut |at| {
                    !self.norm.get(at).is_some_and(|&c| is_ascii_word(c))
                });
                if let Some(candidate) = candidate {
                    let last = self.source_before(candidate);
                    let splits = last.is_some()
                        && candidate < self.len()
                        && self.source_at(candidate) == last;
                    if candidate > start && !splits && self.word_boundary_after(candidate) {
                        trimmed = Some(candidate);
                    }
                }
            }
            let Some(trimmed) = trimmed else {
                // ADR-019 (5): a body that reached `L_max` mid word run is
                // accepted and extended later; a shorter one that fails `\b`
                // stays rejected.
                if pattern.extend_word_run
                    && let Some(extensions) = extensions
                    && raw_end < self.len()
                    && raw_end - start >= pattern.max_length
                    && is_word_run(self.norm[raw_end])
                {
                    extensions.push(Extension {
                        start,
                        end: raw_end,
                        kind: pattern.kind,
                    });
                    return Some(raw_end);
                }
                return None;
            };
            end = trimmed;
        }
        if pattern.digit_boundary.is_some_and(|b| b.at_end()) && !self.boundary_after(end) {
            // A glued accepted token of another kind right after this one is
            // a valid right boundary; the adjacency pass takes it.
            if allow_continuation && self.accepts_glued_continuation(pattern.kind, raw_end) {
                return Some(raw_end);
            }
            end = self.shorter_end_after(pattern, start, raw_end)?;
        }
        if self.below_min_digits(pattern, start, end) {
            return None;
        }
        // A start on a super/subscript glyph mixed with real digits: when the
        // real-digit start of the same run covers as much, it wins, so a
        // leading marker stays visible.
        if pattern.digit_boundary.is_some_and(|b| b.at_start())
            && self.starts_on_digit(start)
            && !self.starts_on_original_digit(start)
            && self.starts_on_super_sub_digit(start)
            && let Some(aligned) = self.first_original_digit_in_run(start, end)
            && aligned > start
            && self
                .probe_at(pattern, aligned)
                .is_some_and(|aligned_end| aligned_end >= end)
        {
            return None;
        }
        Some(end)
    }

    /// ADR-019 (7): a glued continuation is a right boundary only when it is
    /// itself accepted (with no further relaxation) and of another kind.
    fn accepts_glued_continuation(&self, current: RedactionKind, start: usize) -> bool {
        if start == 0 || start >= self.len() || !is_digit(self.norm[start]) {
            return false;
        }
        PATTERNS
            .iter()
            .filter(|pattern| pattern.digit_boundary.is_some() && pattern.kind != current)
            .any(|pattern| {
                self.raw_match(pattern, start).is_some_and(|raw_end| {
                    self.resolve_end(pattern, start, raw_end, true, None, false)
                        .is_some()
                })
            })
    }

    /// Adds a span in original coordinates, coalescing it into the last span
    /// of the same kind that it starts inside of or right after.
    fn record_span(
        &self,
        spans: &mut Vec<RedactionSpan>,
        ends: &mut BTreeSet<usize>,
        start: usize,
        end: usize,
        kind: RedactionKind,
    ) {
        if end <= start {
            return;
        }
        let (Some(first), Some(last)) = (
            self.original(self.source_at(start)),
            self.original(self.source_before(end)),
        ) else {
            return;
        };
        let (original_start, original_end) = (first.start, last.end());
        ends.insert(original_end);
        if let Some(previous) = spans.last_mut()
            && previous.kind == kind
            && original_start >= previous.start
            && original_start <= previous.end
        {
            previous.end = previous.end.max(original_end);
            return;
        }
        spans.push(RedactionSpan {
            start: original_start,
            end: original_end,
            kind,
        });
    }

    /// Tokens glued directly after an accepted token: only that context makes
    /// their start valid. Each original end is queued at most once.
    fn scan_adjacent(
        &self,
        spans: &mut Vec<RedactionSpan>,
        ends: &mut BTreeSet<usize>,
        extensions: &mut Vec<Extension>,
    ) {
        let mut queue: Vec<usize> = ends.iter().copied().collect();
        let mut queued: HashSet<usize> = queue.iter().copied().collect();
        let mut cursor = 0;
        while let Some(&original_end) = queue.get(cursor) {
            cursor += 1;
            let Some(start) = self.to_normalized(original_end) else {
                continue;
            };
            if start >= self.len() {
                continue;
            }
            for pattern in PATTERNS.iter() {
                self.tick();
                let Some(raw_end) = self.raw_match(pattern, start) else {
                    continue;
                };
                let Some(end) =
                    self.resolve_end(pattern, start, raw_end, true, Some(&mut *extensions), true)
                else {
                    continue;
                };
                self.record_span(spans, ends, start, end, pattern.kind);
                if let Some(last) = spans.last()
                    && queued.insert(last.end)
                {
                    queue.push(last.end);
                }
            }
        }
    }

    fn scan(&self) -> Vec<RedactionSpan> {
        let mut spans = Vec::new();
        let mut ends = BTreeSet::new();
        let mut extensions = Vec::new();
        for pattern in PATTERNS.iter() {
            // Every start is a candidate; after an accepted match the next
            // attempt starts one character later, never at the match's end.
            for start in 0..self.len() {
                self.tick();
                if !pattern.can_start_with(self.norm[start]) {
                    continue;
                }
                let Some(raw_end) = self.raw_match(pattern, start) else {
                    continue;
                };
                if let Some(end) =
                    self.resolve_end(pattern, start, raw_end, false, Some(&mut extensions), true)
                {
                    self.record_span(&mut spans, &mut ends, start, end, pattern.kind);
                }
            }
        }

        self.scan_adjacent(&mut spans, &mut ends, &mut extensions);

        // ADR-019 (5): extend a capped key body to the end of its
        // `[A-Za-z0-9_-]` run.
        if !extensions.is_empty() {
            let length = self.len();
            let mut run_end = vec![length; length + 1];
            for index in (0..length).rev() {
                run_end[index] = if is_word_run(self.norm[index]) {
                    run_end[index + 1]
                } else {
                    index
                };
            }
            for candidate in &extensions {
                let end = run_end[candidate.end].max(candidate.end);
                self.record_span(&mut spans, &mut ends, candidate.start, end, candidate.kind);
            }
        }

        union_spans(spans)
    }
}

const fn is_plus(c: char) -> bool {
    matches!(c, '+' | '＋')
}

/// Unions overlapping spans; each union takes the highest-priority kind
/// (RRN > phone > email > API key). Adjacent spans stay apart.
fn union_spans(mut spans: Vec<RedactionSpan>) -> Vec<RedactionSpan> {
    spans.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<RedactionSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut()
            && span.start < last.end
        {
            last.end = last.end.max(span.end);
            if span.kind.priority() < last.kind.priority() {
                last.kind = span.kind;
            }
            continue;
        }
        merged.push(span);
    }
    merged
}

/// What `redactWithSpans` gives: the masked text, the counts, the spans, and
/// the work done (for the linearity tests).
pub(super) struct Scanned {
    pub(super) text: String,
    pub(super) report: Vec<RedactionCount>,
    pub(super) spans: Vec<RedactionSpan>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) steps: u64,
}

pub(super) fn scan(text: &str) -> Scanned {
    if !could_contain_match(text) {
        return Scanned {
            text: text.to_owned(),
            report: Vec::new(),
            spans: Vec::new(),
            steps: text.len() as u64,
        };
    }
    let scanner = Scanner::new(text);
    let spans = scanner.scan();
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut counts = [0_usize; 4];
    for span in &spans {
        output.push_str(&scanner.text[cursor..span.start]);
        output.push_str(span.kind.mask());
        cursor = span.end;
        counts[span.kind.report_index()] += 1;
    }
    output.push_str(&scanner.text[cursor..]);
    let report = RedactionKind::REPORT_ORDER
        .iter()
        .zip(counts)
        .filter(|&(_, count)| count > 0)
        .map(|(&kind, count)| RedactionCount { kind, count })
        .collect();
    Scanned {
        text: output,
        report,
        spans,
        steps: scanner.steps.get().saturating_add(text.len() as u64),
    }
}
