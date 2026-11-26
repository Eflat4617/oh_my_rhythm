//! Note grounding (SERVER-SPEC §7.8; `buildNoteContext` of
//! `note-context.ts`): the notes linked to a session's goal become ranked,
//! redacted, fenced sections for a `decomposition@v4` input.
//!
//! The pipeline is deterministic and free of I/O:
//!
//! 1. Eligibility, again (the store's query already filters): each document
//!    once, the owner's own, not deleted, `llm_allowed`, at most
//!    [`NoteContextLimits::max_documents`].
//! 2. The whole title and body are redacted before anything is split, so a
//!    value across a paragraph break is masked as the scanner sees it.
//! 3. HTML comments go: rendered Markdown does not show them.
//! 4. The body is split into paragraph sections ([`split_note_sections`]),
//!    each sanitised ([`sanitize_untrusted_text`]) and redacted again.
//! 5. Sections are ranked by the terms they share with the query
//!    ([`note_terms`]; the query is never sent). A section that shares none
//!    is only a candidate as its note's first. Candidates are taken by score,
//!    then note order, then section order, while they fit the byte budget and
//!    the section cap, and are sent back in note and section order.
//! 6. Each picked section is its own
//!    `<untrusted_document id="…" section="…" hash="…">` block ([`note_block`]),
//!    escaped by [`escape_untrusted_content`].
//!
//! The result names what was sent (section hashes, bytes, the body's
//! SHA-256) for `note_ai_usage` and the run's redaction report; the note text
//! exists only inside `blocks`. [`crate::grounded`] checks the model's
//! references against it.

mod sections;
mod tables;
mod text;

#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use sections::{NoteSection, split_note_sections};
pub use text::{escape_untrusted_content, note_terms, sanitize_untrusted_text};

use crate::fence::{is_safe_attribute, truncate_utf8};
use crate::grounded::truncate_code_units;
use crate::redact::{RedactInputTooLarge, RedactionReport, check_redact_input_size, redact_into};
use sections::strip_html_comments;
use text::{collapse_whitespace, js_trim, overlap};

pub(crate) use text::{is_folded_word, match_folded};

/// The builder's version, kept with what was sent.
pub const NOTE_CONTEXT_BUILDER_VERSION: &str = "note-context@1";

/// How much of the notes one call may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteContextLimits {
    /// UTF-8 bytes of all picked section contents, before escaping.
    pub byte_budget: usize,
    /// UTF-8 bytes of one section's content; a longer one is cut at a
    /// character boundary and ends with [`crate::fence::TRUNCATION_MARKER`].
    pub max_section_bytes: usize,
    /// Sections picked.
    pub max_sections: usize,
    /// Documents considered, in the caller's order.
    pub max_documents: usize,
}

/// The reference's limits: 6,144 bytes, 1,536 bytes a section, 12 sections,
/// 10 documents.
pub const DEFAULT_NOTE_CONTEXT_LIMITS: NoteContextLimits = NoteContextLimits {
    byte_budget: 6_144,
    max_section_bytes: 1_536,
    max_sections: 12,
    max_documents: 10,
};

impl Default for NoteContextLimits {
    fn default() -> Self {
        DEFAULT_NOTE_CONTEXT_LIMITS
    }
}

impl NoteContextLimits {
    fn checked(self) -> Result<Self, NoteContextError> {
        for (name, value) in [
            ("byte_budget", self.byte_budget),
            ("max_section_bytes", self.max_section_bytes),
            ("max_sections", self.max_sections),
            ("max_documents", self.max_documents),
        ] {
            if value == 0 {
                return Err(NoteContextError::InvalidLimit { name });
            }
        }
        Ok(self)
    }
}

/// One note offered to the builder (`NoteContextDocument`). `version` and
/// `updated_at` (epoch milliseconds) are passed through to the usage record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NoteDocument<'a> {
    /// The note's id; it becomes a block attribute, so a picked note needs an
    /// id of 1-128 characters of `A-Z a-z 0-9 . _ : -`.
    pub id: &'a str,
    /// The owner the caller read the note for. The planner core has one
    /// owner per store, so this is the request's owner unless something went
    /// wrong; the check is the reference's defence in depth.
    pub owner_id: &'a str,
    /// The title as stored.
    pub title: &'a str,
    /// The Markdown body as stored.
    pub body_md: &'a str,
    /// The note's own consent to be sent.
    pub llm_allowed: bool,
    /// The note's version.
    pub version: u32,
    /// When the note last changed (epoch milliseconds).
    pub updated_at: i64,
    /// When the note was deleted, if it was.
    pub deleted_at: Option<i64>,
}

impl fmt::Debug for NoteDocument<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteDocument")
            .field("id", &self.id)
            .field("owner_id", &self.owner_id)
            .field("title_bytes", &self.title.len())
            .field("body_bytes", &self.body_md.len())
            .field("llm_allowed", &self.llm_allowed)
            .field("version", &self.version)
            .field("updated_at", &self.updated_at)
            .field("deleted_at", &self.deleted_at)
            .finish()
    }
}

/// What to build a context from (`NoteContextRequest`).
#[derive(Clone, Copy)]
pub struct NoteContextRequest<'a> {
    /// The owner whose notes may be sent.
    pub owner_id: &'a str,
    /// The text sections are ranked by (the intake's title, description,
    /// deliverable, progress and prerequisites); never sent.
    pub query: &'a str,
    /// The candidate notes, most relevant first (the store's order).
    pub documents: &'a [NoteDocument<'a>],
    /// The limits ([`DEFAULT_NOTE_CONTEXT_LIMITS`] by default).
    pub limits: NoteContextLimits,
}

impl fmt::Debug for NoteContextRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteContextRequest")
            .field("owner_id", &self.owner_id)
            .field("query_bytes", &self.query.len())
            .field("documents", &self.documents)
            .field("limits", &self.limits)
            .finish()
    }
}

/// One section that was sent. Its `Debug` leaves the heading out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteContextSection {
    /// The note's id.
    pub doc_id: String,
    /// The section's number in its note, from 0.
    pub index: usize,
    /// The nearest heading above the section as it was sent (redacted with
    /// the body, sanitised, whitespace collapsed, at most
    /// [`MAX_SECTION_HEADING`] UTF-16 units), or `None` for a section under
    /// no heading or a blank one. The fork's, so that a draft's evidence can
    /// say which part of a note it cites; it is not part of the reference's
    /// shape and stays out of the serialized form.
    #[serde(skip)]
    pub heading: Option<String>,
    /// [`section_hash_of`] of the note id, a newline and the content: what a
    /// model must cite.
    pub section_hash: String,
    /// The content's UTF-8 bytes, before escaping.
    pub bytes: usize,
    /// Its rank: twice the terms it shares with the query plus those its
    /// note's title shares.
    pub score: usize,
}

impl fmt::Debug for NoteContextSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteContextSection")
            .field("doc_id", &self.doc_id)
            .field("index", &self.index)
            .field("heading_bytes", &self.heading.as_ref().map(String::len))
            .field("section_hash", &self.section_hash)
            .field("bytes", &self.bytes)
            .field("score", &self.score)
            .finish()
    }
}

/// The most UTF-16 units of a section's heading kept for display.
pub const MAX_SECTION_HEADING: usize = 100;

/// A section's heading as shown with its evidence: sanitised, whitespace
/// collapsed and trimmed, cut to [`MAX_SECTION_HEADING`] UTF-16 units; none
/// when nothing is left.
fn shown_heading(heading: Option<&str>) -> Option<String> {
    let text = js_trim(&collapse_whitespace(&sanitize_untrusted_text(heading?))).to_owned();
    (!text.is_empty()).then(|| truncate_code_units(text, MAX_SECTION_HEADING))
}

/// What one note gave (for `note_ai_usage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteDocumentUsage {
    /// The note's id.
    pub doc_id: String,
    /// The note's version when it was read.
    pub version: u32,
    /// [`body_hash_of`] of the stored body (a later edit changes it).
    pub body_hash: String,
    /// When the note last changed (epoch milliseconds).
    pub updated_at: i64,
    /// The hashes of its sections that were sent, in section order.
    pub section_hashes: Vec<String>,
    /// Their bytes.
    pub sent_bytes: usize,
}

/// Why a note was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteExclusionReason {
    /// Another owner's note.
    OtherOwner,
    /// The note's own consent is off.
    NotLlmAllowed,
    /// The note is deleted.
    Deleted,
    /// More notes than [`NoteContextLimits::max_documents`].
    DocumentLimit,
    /// None of its sections was picked.
    NoSelectedSection,
}

impl NoteExclusionReason {
    /// The reference's name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OtherOwner => "other_owner",
            Self::NotLlmAllowed => "not_llm_allowed",
            Self::Deleted => "deleted",
            Self::DocumentLimit => "document_limit",
            Self::NoSelectedSection => "no_selected_section",
        }
    }
}

/// A note that was left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteExclusion {
    /// The note's id.
    pub doc_id: String,
    /// Why.
    pub reason: NoteExclusionReason,
}

/// The built context (`NoteContextResult`). Its `Debug` leaves the blocks
/// out.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteContext {
    /// [`NOTE_CONTEXT_BUILDER_VERSION`].
    pub version: &'static str,
    /// The fenced sections in note and section order: the only place note
    /// text appears.
    pub blocks: Vec<String>,
    /// What each block holds, in the same order.
    pub sections: Vec<NoteContextSection>,
    /// What each note gave, in note order.
    pub documents: Vec<NoteDocumentUsage>,
    /// The notes left out: first those refused outright, in request order,
    /// then those with no section picked.
    pub excluded: Vec<NoteExclusion>,
    /// The kinds and counts masked in what was sent: both passes over the
    /// sent sections, the whole-text pass of the notes they came from.
    pub redaction_report: RedactionReport,
    /// Bytes of all section contents.
    pub total_bytes: usize,
}

impl NoteContext {
    /// Whether no section was picked: the intake then sends the ungrounded
    /// `decomposition@v3` input instead.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }
}

impl fmt::Debug for NoteContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteContext")
            .field("version", &self.version)
            .field("blocks", &self.blocks.len())
            .field("sections", &self.sections)
            .field("documents", &self.documents)
            .field("excluded", &self.excluded)
            .field("redaction_report", &self.redaction_report)
            .field("total_bytes", &self.total_bytes)
            .finish()
    }
}

/// Why a context could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteContextError {
    /// A limit is 0.
    InvalidLimit {
        /// The limit's field.
        name: &'static str,
    },
    /// An eligible note's title or body is over
    /// [`crate::messages::MAX_REDACT_INPUT`] UTF-16 units.
    InputTooLarge(RedactInputTooLarge),
    /// A picked note's id (or another block attribute) is not 1-128
    /// characters of `A-Z a-z 0-9 . _ : -`.
    InvalidAttribute {
        /// `id`, `hash` or `section`.
        name: &'static str,
    },
}

impl fmt::Display for NoteContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimit { name } => {
                write!(f, "note context limit {name} must be a positive integer")
            }
            Self::InputTooLarge(error) => fmt::Display::fmt(error, f),
            Self::InvalidAttribute { name } => write!(
                f,
                "untrusted document {name} must match ^[A-Za-z0-9._:-]{{1,128}}$"
            ),
        }
    }
}

impl std::error::Error for NoteContextError {}

impl From<RedactInputTooLarge> for NoteContextError {
    fn from(error: RedactInputTooLarge) -> Self {
        Self::InputTooLarge(error)
    }
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// The first 16 hex digits (64 bits) of the SHA-256 of `content`: unique
/// within one prompt and easy for a model to copy. The builder hashes the
/// note id, a newline and the section's content.
#[must_use]
pub fn section_hash_of(content: &str) -> String {
    let mut hash = sha256_hex(content);
    hash.truncate(16);
    hash
}

/// The SHA-256 (hex) of a note's stored body, which shows a later edit.
#[must_use]
pub fn body_hash_of(body_md: &str) -> String {
    sha256_hex(body_md)
}

fn attribute<'a>(value: &'a str, name: &'static str) -> Result<&'a str, NoteContextError> {
    if is_safe_attribute(value) {
        Ok(value)
    } else {
        Err(NoteContextError::InvalidAttribute { name })
    }
}

/// One fenced note section (`buildNoteBlock`):
/// `<untrusted_document id="…" section="…" hash="…">`, a newline, the
/// content escaped by [`escape_untrusted_content`], a newline and the closing
/// tag.
///
/// # Errors
///
/// [`NoteContextError::InvalidAttribute`] for an id or hash that is not 1-128
/// characters of `A-Z a-z 0-9 . _ : -`.
pub fn note_block(
    doc_id: &str,
    index: usize,
    section_hash: &str,
    content: &str,
) -> Result<String, NoteContextError> {
    let id = attribute(doc_id, "id")?;
    let hash = attribute(section_hash, "hash")?;
    let section = index.to_string();
    let section = attribute(&section, "section")?;
    let escaped = escape_untrusted_content(content);
    let mut block = String::with_capacity(escaped.len() + id.len() + hash.len() + 80);
    let _ = write!(
        block,
        "<untrusted_document id=\"{id}\" section=\"{section}\" hash=\"{hash}\">\n{escaped}\n</untrusted_document>"
    );
    Ok(block)
}

#[derive(Debug)]
struct Candidate {
    doc_order: usize,
    index: usize,
    heading: Option<String>,
    score: usize,
    content: String,
    second_pass: RedactionReport,
}

/// Builds the note context of one call (`buildNoteContext`; see the module
/// documentation for the pipeline).
///
/// # Errors
///
/// [`NoteContextError::InvalidLimit`] for a zero limit,
/// [`NoteContextError::InputTooLarge`] for an eligible note over the
/// redaction cap (the first one, in request order), and
/// [`NoteContextError::InvalidAttribute`] for a picked note whose id cannot be
/// an attribute. None of them carries note text.
pub fn build_note_context(
    request: &NoteContextRequest<'_>,
) -> Result<NoteContext, NoteContextError> {
    let limits = request.limits.checked()?;
    let query_terms = note_terms(request.query);
    let mut excluded = Vec::new();
    let mut eligible: Vec<&NoteDocument<'_>> = Vec::new();
    let mut seen = BTreeSet::new();
    for doc in request.documents {
        if !seen.insert(doc.id) {
            continue;
        }
        let reason = if doc.owner_id != request.owner_id {
            Some(NoteExclusionReason::OtherOwner)
        } else if doc.deleted_at.is_some() {
            Some(NoteExclusionReason::Deleted)
        } else if !doc.llm_allowed {
            Some(NoteExclusionReason::NotLlmAllowed)
        } else if eligible.len() >= limits.max_documents {
            Some(NoteExclusionReason::DocumentLimit)
        } else {
            None
        };
        match reason {
            Some(reason) => excluded.push(NoteExclusion {
                doc_id: doc.id.to_owned(),
                reason,
            }),
            None => eligible.push(doc),
        }
    }

    let mut first_pass = Vec::with_capacity(eligible.len());
    let mut candidates = Vec::new();
    for (doc_order, doc) in eligible.iter().enumerate() {
        check_redact_input_size(doc.title)?;
        check_redact_input_size(doc.body_md)?;
        let mut report = RedactionReport::new();
        let title = redact_into(doc.title, &mut report);
        let body = redact_into(doc.body_md, &mut report);
        first_pass.push(report);
        let clean_title =
            js_trim(&collapse_whitespace(&sanitize_untrusted_text(&title))).to_owned();
        let title_score = overlap(&note_terms(&clean_title), &query_terms);
        for section in split_note_sections(&strip_html_comments(&body)) {
            let raw = match &section.heading {
                None => section.text,
                Some(heading) if section.text.is_empty() => format!("# {heading}"),
                Some(heading) => format!("# {heading}\n{}", section.text),
            };
            let sanitized = sanitize_untrusted_text(&raw);
            let text = js_trim(&sanitized);
            if text.is_empty() {
                continue;
            }
            let score = overlap(&note_terms(text), &query_terms) * 2 + title_score;
            if score == 0 && section.index != 0 {
                continue;
            }
            let mut second_pass = RedactionReport::new();
            let redacted = redact_into(text, &mut second_pass);
            let content = truncate_utf8(
                &format!("title: {clean_title}\n---\n{redacted}"),
                limits.max_section_bytes,
            )
            .into_owned();
            candidates.push(Candidate {
                doc_order,
                index: section.index,
                heading: shown_heading(section.heading.as_deref()),
                score,
                content,
                second_pass,
            });
        }
    }

    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then(left.doc_order.cmp(&right.doc_order))
            .then(left.index.cmp(&right.index))
    });
    let mut picked = Vec::new();
    let mut total_bytes = 0;
    for candidate in candidates {
        if picked.len() >= limits.max_sections {
            break;
        }
        let bytes = candidate.content.len();
        if total_bytes + bytes > limits.byte_budget {
            continue;
        }
        total_bytes += bytes;
        picked.push(candidate);
    }
    picked.sort_by_key(|candidate| (candidate.doc_order, candidate.index));

    let mut redaction_report = RedactionReport::new();
    let mut blocks = Vec::with_capacity(picked.len());
    let mut sections = Vec::with_capacity(picked.len());
    let mut used: Vec<(usize, NoteDocumentUsage)> = Vec::new();
    for candidate in &picked {
        let doc = eligible[candidate.doc_order];
        let section_hash = section_hash_of(&format!("{}\n{}", doc.id, candidate.content));
        let bytes = candidate.content.len();
        blocks.push(note_block(
            doc.id,
            candidate.index,
            &section_hash,
            &candidate.content,
        )?);
        sections.push(NoteContextSection {
            doc_id: doc.id.to_owned(),
            index: candidate.index,
            heading: candidate.heading.clone(),
            section_hash: section_hash.clone(),
            bytes,
            score: candidate.score,
        });
        match used.last_mut() {
            Some((order, usage)) if *order == candidate.doc_order => {
                usage.section_hashes.push(section_hash);
                usage.sent_bytes += bytes;
            }
            _ => used.push((
                candidate.doc_order,
                NoteDocumentUsage {
                    doc_id: doc.id.to_owned(),
                    version: doc.version,
                    body_hash: body_hash_of(doc.body_md),
                    updated_at: doc.updated_at,
                    section_hashes: vec![section_hash],
                    sent_bytes: bytes,
                },
            )),
        }
        redaction_report.merge(&candidate.second_pass);
    }
    for (doc_order, _) in &used {
        redaction_report.merge(&first_pass[*doc_order]);
    }
    for (doc_order, doc) in eligible.iter().enumerate() {
        if !used.iter().any(|(order, _)| *order == doc_order) {
            excluded.push(NoteExclusion {
                doc_id: doc.id.to_owned(),
                reason: NoteExclusionReason::NoSelectedSection,
            });
        }
    }

    Ok(NoteContext {
        version: NOTE_CONTEXT_BUILDER_VERSION,
        blocks,
        sections,
        documents: used.into_iter().map(|(_, usage)| usage).collect(),
        excluded,
        redaction_report,
        total_bytes,
    })
}
