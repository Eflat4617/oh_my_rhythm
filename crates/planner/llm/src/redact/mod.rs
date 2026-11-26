//! Redaction of personal data and secrets before anything leaves the device
//! (SERVER-SPEC §7.6; `redact` of `privacy.ts`, ADR-019).
//!
//! The scanner looks for four kinds of values (email addresses, phone
//! numbers, Korean resident registration numbers and API-key-like tokens) on
//! an NFKC copy of the text with default-ignorable characters removed and
//! whitespace runs folded, and masks the matching spans of the *original*
//! text with a fixed string per kind. So fullwidth digits, `＠` and
//! zero-width characters cannot hide a value, while boundaries (a digit or a
//! word character next to a match) are judged on the original characters. The
//! masking is one-way: nothing maps a mask back to its value, and the report
//! holds kinds and counts only.
//!
//! Best effort (outside the guarantees): names, postal addresses, account
//! numbers, obfuscated (`[at]`) or spaced addresses, IDN domains and opaque
//! tokens. `tests/fixtures/redaction-pack.json` is the oracle pack: what the
//! reference's `redactWithSpans` gave for a corpus and seeded fuzzing, which
//! this port matches span for span.

mod matcher;
mod patterns;
mod scanner;
pub(crate) mod tables;

#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod pack_tests;
#[cfg(test)]
pub(crate) mod test_corpus;
#[cfg(test)]
mod tests;

use std::fmt;

use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};
use serde_json::{Map, Value};

pub use crate::messages::MAX_REDACT_INPUT;

/// What a span is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RedactionKind {
    /// An email address.
    Email,
    /// A phone number.
    Phone,
    /// A Korean resident registration number.
    Rrn,
    /// An API key, access token or bearer JWT.
    ApiKey,
}

impl RedactionKind {
    /// The kinds in the report's order.
    pub const REPORT_ORDER: [Self; 4] = [Self::Email, Self::Phone, Self::Rrn, Self::ApiKey];

    /// The kind as the report writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Rrn => "rrn",
            Self::ApiKey => "api_key",
        }
    }

    /// The text that replaces a value of this kind.
    #[must_use]
    pub const fn mask(self) -> &'static str {
        match self {
            Self::Email => "[REDACTED_EMAIL]",
            Self::Phone => "[REDACTED_PHONE]",
            Self::Rrn => "[REDACTED_RRN]",
            Self::ApiKey => "[REDACTED_API_KEY]",
        }
    }

    /// Overlapping spans take the kind with the lowest value.
    const fn priority(self) -> u8 {
        match self {
            Self::Rrn => 0,
            Self::Phone => 1,
            Self::Email => 2,
            Self::ApiKey => 3,
        }
    }

    const fn report_index(self) -> usize {
        match self {
            Self::Email => 0,
            Self::Phone => 1,
            Self::Rrn => 2,
            Self::ApiKey => 3,
        }
    }
}

impl fmt::Display for RedactionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How many values of one kind were masked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedactionCount {
    /// The kind.
    pub kind: RedactionKind,
    /// How many spans of it.
    pub count: usize,
}

/// A redacted text and its report.
#[derive(Clone, PartialEq, Eq)]
pub struct Redaction {
    /// The text with each span replaced by its kind's mask.
    pub text: String,
    /// The count of each kind found, in [`RedactionKind::REPORT_ORDER`],
    /// without the kinds that were not found. Never a value.
    pub report: Vec<RedactionCount>,
}

impl fmt::Debug for Redaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redaction")
            .field("text_bytes", &self.text.len())
            .field("report", &self.report)
            .finish()
    }
}

/// One masked span of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RedactionSpan {
    /// Its first byte in the input.
    pub start: usize,
    /// The byte after its end.
    pub end: usize,
    /// The kind it is masked as.
    pub kind: RedactionKind,
}

/// Masks the email addresses, phone numbers, resident registration numbers
/// and API keys of `text`.
///
/// It takes any length; callers that redact user text before a call check
/// [`check_redact_input_size`] first.
#[must_use]
pub fn redact(text: &str) -> Redaction {
    redact_with_spans(text).0
}

/// [`redact`] with the masked spans of the input (byte offsets, merged,
/// in order).
#[must_use]
pub fn redact_with_spans(text: &str) -> (Redaction, Vec<RedactionSpan>) {
    let scanned = scanner::scan(text);
    (
        Redaction {
            text: scanned.text,
            report: scanned.report,
        },
        scanned.spans,
    )
}

/// The work the scanner did on `text` (matcher steps and scanner loops), for
/// tests that check it grows linearly with the input.
#[cfg(test)]
pub(crate) fn scan_steps(text: &str) -> u64 {
    scanner::scan(text).steps
}

/// Merges overlapping spans into their union, keeping the first span's kind;
/// adjacent spans stay apart (`mergeSpans`).
#[must_use]
pub fn merge_spans(spans: &[RedactionSpan]) -> Vec<RedactionSpan> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<RedactionSpan> = Vec::with_capacity(sorted.len());
    for span in sorted {
        if let Some(last) = merged.last_mut()
            && span.start < last.end
        {
            last.end = last.end.max(span.end);
            continue;
        }
        merged.push(span);
    }
    merged
}

/// A text longer than [`MAX_REDACT_INPUT`] UTF-16 units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedactInputTooLarge {
    /// Its length in UTF-16 units.
    pub length: usize,
}

impl fmt::Display for RedactInputTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "redaction input length {} exceeds MAX_REDACT_INPUT ({MAX_REDACT_INPUT})",
            self.length
        )
    }
}

impl std::error::Error for RedactInputTooLarge {}

/// Refuses a text longer than [`MAX_REDACT_INPUT`] UTF-16 units
/// (`assertRedactInputSize`), so a hostile note cannot force a
/// multi-megabyte scan.
///
/// # Errors
///
/// [`RedactInputTooLarge`] with the length (never the text).
pub fn check_redact_input_size(text: &str) -> Result<(), RedactInputTooLarge> {
    // UTF-8 bytes bound UTF-16 units from above: count only when it matters.
    if text.len() <= MAX_REDACT_INPUT {
        return Ok(());
    }
    let length: usize = text.chars().map(char::len_utf16).sum();
    if length > MAX_REDACT_INPUT {
        return Err(RedactInputTooLarge { length });
    }
    Ok(())
}

/// The kinds and counts masked over one call's inputs (`redactionReport`,
/// kept on the agent run). Never a value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RedactionReport {
    counts: [usize; 4],
}

impl RedactionReport {
    /// An empty report.
    #[must_use]
    pub const fn new() -> Self {
        Self { counts: [0; 4] }
    }

    /// Adds the counts of one redaction.
    pub fn add(&mut self, counts: &[RedactionCount]) {
        for entry in counts {
            let slot = &mut self.counts[entry.kind.report_index()];
            *slot = slot.saturating_add(entry.count);
        }
    }

    /// Adds another report.
    pub fn merge(&mut self, other: &Self) {
        for (slot, count) in self.counts.iter_mut().zip(other.counts) {
            *slot = slot.saturating_add(count);
        }
    }

    /// The count of one kind.
    #[must_use]
    pub const fn count(&self, kind: RedactionKind) -> usize {
        self.counts[kind.report_index()]
    }

    /// Whether nothing was masked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.counts.iter().all(|&count| count == 0)
    }

    /// The kinds found and their counts, in [`RedactionKind::REPORT_ORDER`].
    #[must_use]
    pub fn counts(&self) -> Vec<RedactionCount> {
        RedactionKind::REPORT_ORDER
            .iter()
            .map(|&kind| RedactionCount {
                kind,
                count: self.count(kind),
            })
            .filter(|entry| entry.count > 0)
            .collect()
    }

    /// The report as a JSON object, `{"email": 1, "phone": 2}`, with the
    /// kinds found only.
    #[must_use]
    pub fn to_json(&self) -> Value {
        Value::Object(
            self.counts()
                .into_iter()
                .map(|entry| (entry.kind.as_str().to_owned(), Value::from(entry.count)))
                .collect::<Map<_, _>>(),
        )
    }
}

impl Serialize for RedactionReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let counts = self.counts();
        let mut map = serializer.serialize_map(Some(counts.len()))?;
        for entry in counts {
            map.serialize_entry(entry.kind.as_str(), &entry.count)?;
        }
        map.end()
    }
}

/// Redacts `text` and adds its counts to `report`.
pub fn redact_into(text: &str, report: &mut RedactionReport) -> String {
    let redaction = redact(text);
    report.add(&redaction.report);
    redaction.text
}

/// Redacts every string of a JSON value (object keys are left as they are)
/// and adds the counts to `report` (the reference's `redactValue`).
pub fn redact_value(value: &Value, report: &mut RedactionReport) -> Value {
    match value {
        Value::String(text) => Value::String(redact_into(text, report)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value(item, report))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), redact_value(item, report)))
                .collect(),
        ),
        other => other.clone(),
    }
}
