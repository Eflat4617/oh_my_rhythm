//! What a model may cite and what it may not carry out of the notes
//! (SERVER-SPEC §7.8; `groundingIndexOf`, `partitionGroundedRefs` and
//! `neutralizeLinks` of `note-context.ts`, and `grounded-output.ts`).
//!
//! [`sanitize_grounded_decomposition`] runs on a `decomposition@v4` output
//! after schema validation (`llm.decomposition.v2` refuses unknown fields
//! such as injected `actions` or `tool_calls`) and before the draft rules:
//! evidence must cite a (note, section hash) pair that was sent and steps of
//! this draft, and links copied from a note are replaced in every free text.
//! Nothing in the planner opens a URL or runs a command; this only keeps a
//! planted link out of the suggestion the user is asked to approve.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::note_context::{NoteContextSection, is_folded_word, match_folded};
use crate::redact::tables::is_js_whitespace;

#[cfg(test)]
mod tests;

/// The references a model may cite in one call (`GroundingIndex`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundingIndex {
    sections_by_doc: BTreeMap<String, BTreeSet<String>>,
    task_ids: BTreeSet<String>,
}

impl GroundingIndex {
    /// The sections a context sent and the tasks the call may name
    /// (`groundingIndexOf`).
    #[must_use]
    pub fn of(sections: &[NoteContextSection], task_ids: &[&str]) -> Self {
        let mut index = Self::default();
        for section in sections {
            index.add_section(&section.doc_id, &section.section_hash);
        }
        for task_id in task_ids {
            index.add_task(task_id);
        }
        index
    }

    /// Adds a sent section.
    pub fn add_section(&mut self, doc_id: &str, section_hash: &str) {
        self.sections_by_doc
            .entry(doc_id.to_owned())
            .or_default()
            .insert(section_hash.to_owned());
    }

    /// Adds a task the call may name.
    pub fn add_task(&mut self, task_id: &str) {
        self.task_ids.insert(task_id.to_owned());
    }

    /// Whether any section of the note was sent.
    #[must_use]
    pub fn has_document(&self, doc_id: &str) -> bool {
        self.sections_by_doc.contains_key(doc_id)
    }

    /// Whether this section of the note was sent.
    #[must_use]
    pub fn has_section(&self, doc_id: &str, section_hash: &str) -> bool {
        self.sections_by_doc
            .get(doc_id)
            .is_some_and(|hashes| hashes.contains(section_hash))
    }

    /// Whether the call may name the task.
    #[must_use]
    pub fn has_task(&self, task_id: &str) -> bool {
        self.task_ids.contains(task_id)
    }

    /// Why a reference is not one of these, if it is not.
    fn refuse(
        &self,
        doc_id: Option<&str>,
        section_hash: Option<&str>,
        task_id: Option<&str>,
    ) -> Option<HallucinatedRefReason> {
        if let Some(doc_id) = doc_id {
            if !self.has_document(doc_id) {
                return Some(HallucinatedRefReason::UnknownDocument);
            }
            if !section_hash.is_some_and(|hash| self.has_section(doc_id, hash)) {
                return Some(HallucinatedRefReason::UnknownSection);
            }
        }
        if task_id.is_some_and(|task_id| !self.has_task(task_id)) {
            return Some(HallucinatedRefReason::UnknownTask);
        }
        None
    }
}

/// Why a reference was removed (`HallucinatedRefReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HallucinatedRefReason {
    /// A note that was not sent.
    UnknownDocument,
    /// A sent note, but a section hash that was not sent (or none).
    UnknownSection,
    /// A task the call did not name.
    UnknownTask,
}

impl HallucinatedRefReason {
    /// The reference's name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownDocument => "unknown_document",
            Self::UnknownSection => "unknown_section",
            Self::UnknownTask => "unknown_task",
        }
    }
}

/// Something that may cite a note section or a task.
pub trait GroundedRef {
    /// The note it cites.
    fn doc_id(&self) -> Option<&str>;
    /// The section of that note it cites.
    fn section_hash(&self) -> Option<&str>;
    /// The task it names.
    fn task_id(&self) -> Option<&str> {
        None
    }
}

/// A bare reference (`GroundedRefCandidate`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundedRefCandidate {
    /// The note it cites.
    pub doc_id: Option<String>,
    /// The section of that note it cites.
    pub section_hash: Option<String>,
    /// The task it names.
    pub task_id: Option<String>,
}

impl GroundedRef for GroundedRefCandidate {
    fn doc_id(&self) -> Option<&str> {
        self.doc_id.as_deref()
    }

    fn section_hash(&self) -> Option<&str> {
        self.section_hash.as_deref()
    }

    fn task_id(&self) -> Option<&str> {
        self.task_id.as_deref()
    }
}

/// The references kept and those removed, each in input order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundedRefPartition<T> {
    /// Those the index holds.
    pub kept: Vec<T>,
    /// The others, with the reason.
    pub removed: Vec<(T, HallucinatedRefReason)>,
}

/// Splits references into those the index holds and those it does not
/// (`partitionGroundedRefs`): a note that was not sent, a section hash of a
/// sent note that was not sent (or none), or a task the call did not name.
pub fn partition_grounded_refs<T: GroundedRef>(
    items: impl IntoIterator<Item = T>,
    index: &GroundingIndex,
) -> GroundedRefPartition<T> {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for item in items {
        match index.refuse(item.doc_id(), item.section_hash(), item.task_id()) {
            Some(reason) => removed.push((item, reason)),
            None => kept.push(item),
        }
    }
    GroundedRefPartition { kept, removed }
}

/// What replaces a link.
pub const LINK_REMOVED: &str = "[link removed]";

/// A text with its links replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFreeText {
    /// The text.
    pub text: String,
    /// How many links were replaced.
    pub removed: usize,
}

const LINK_SCHEMES: [&[u8]; 10] = [
    b"https",
    b"http",
    b"ftp",
    b"file",
    b"data",
    b"javascript",
    b"vbscript",
    b"mailto",
    b"wss",
    b"ws",
];

/// The end of the run of non-whitespace characters from `start`.
fn non_space_end(text: &str, start: usize) -> usize {
    text[start..]
        .find(is_js_whitespace)
        .map_or(text.len(), |offset| start + offset)
}

/// The end of a link that starts at `start` (after a word boundary).
fn link_at(text: &str, start: usize) -> Option<usize> {
    for scheme in LINK_SCHEMES {
        if let Some(end) = match_folded(text, start, scheme)
            && text[end..].starts_with(':')
        {
            return Some(non_space_end(text, end + 1));
        }
    }
    let after = match_folded(text, start, b"www")?;
    if !text[after..].starts_with('.') {
        return None;
    }
    let end = non_space_end(text, after + 1);
    (end > after + 1).then_some(end)
}

/// Replaces every link with [`LINK_REMOVED`] (`neutralizeLinks`): a word
/// that starts with `http`, `https`, `ftp`, `file`, `data`, `javascript`,
/// `vbscript`, `mailto`, `ws` or `wss` and a colon, or with `www.` and one
/// more character, in any case, up to the next whitespace
/// (`/\b(?:https?|ftp|file|data|javascript|vbscript|mailto|wss?):\S*|\bwww\.\S+/giu`).
#[must_use]
pub fn neutralize_links(text: &str) -> LinkFreeText {
    let mut out = String::with_capacity(text.len());
    let mut removed = 0;
    let mut copied = 0;
    let mut previous: Option<char> = None;
    for (index, c) in text.char_indices() {
        if index >= copied
            && !previous.is_some_and(is_folded_word)
            && let Some(end) = link_at(text, index)
        {
            out.push_str(&text[copied..index]);
            out.push_str(LINK_REMOVED);
            removed += 1;
            copied = end;
        }
        previous = Some(c);
    }
    out.push_str(&text[copied..]);
    LinkFreeText { text: out, removed }
}

/// What a step is for (the schema's `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroundedStepKind {
    /// Preparation.
    Prep,
    /// The work itself.
    Work,
    /// A review.
    Review,
    /// Slack.
    Buffer,
}

/// A step's estimate in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundedEstimate {
    /// The median.
    pub p50_minutes: u32,
    /// The 90th percentile.
    pub p90_minutes: u32,
}

/// One step of a note-grounded draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundedStep {
    /// `s1` to `s99`.
    pub key: String,
    /// At most 120 UTF-16 units.
    pub title: String,
    /// At most 300 UTF-16 units.
    pub deliverable: String,
    /// At most 300 UTF-16 units.
    pub done_criteria: String,
    /// What the step is for.
    pub kind: GroundedStepKind,
    /// Its estimate.
    pub estimate: GroundedEstimate,
    /// The keys of the steps before it.
    pub depends_on: Vec<String>,
    /// Whether it may be split across sessions.
    pub splittable: bool,
}

/// Whether evidence states what a note says or what was inferred from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceKind {
    /// The note says so.
    Fact,
    /// Inferred from the note.
    Inference,
}

/// One planning decision a note supports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundedEvidence {
    /// Fact or inference.
    pub kind: EvidenceKind,
    /// The note cited.
    pub doc_id: String,
    /// The section cited.
    pub section_hash: String,
    /// At most 200 UTF-16 units.
    pub statement: String,
    /// The draft steps it supports.
    pub step_keys: Vec<String>,
}

impl GroundedRef for GroundedEvidence {
    fn doc_id(&self) -> Option<&str> {
        Some(&self.doc_id)
    }

    fn section_hash(&self) -> Option<&str> {
        Some(&self.section_hash)
    }
}

/// A `decomposition@v4` output (schema `llm.decomposition.v2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundedDecomposition {
    /// One to twelve steps.
    pub steps: Vec<GroundedStep>,
    /// Each at most 200 UTF-16 units.
    pub assumptions: Vec<String>,
    /// At most five.
    pub questions_remaining: Vec<String>,
    /// At most twelve.
    pub evidence: Vec<GroundedEvidence>,
}

impl GroundedDecomposition {
    /// Reads an output that passed `validate_output(.., "llm.decomposition.v2")`.
    ///
    /// # Errors
    ///
    /// The value does not have the schema's shape.
    pub fn from_value(output: &Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(output)
    }
}

/// Why a reference of the output was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroundedRefIssueReason {
    /// A note that was not sent.
    UnknownDocument,
    /// A sent note, but a section hash that was not sent.
    UnknownSection,
    /// A task the call did not name.
    UnknownTask,
    /// A step key that is not in the draft.
    UnknownStep,
}

impl GroundedRefIssueReason {
    /// The reference's name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownDocument => "unknown_document",
            Self::UnknownSection => "unknown_section",
            Self::UnknownTask => "unknown_task",
            Self::UnknownStep => "unknown_step",
        }
    }
}

impl From<HallucinatedRefReason> for GroundedRefIssueReason {
    fn from(reason: HallucinatedRefReason) -> Self {
        match reason {
            HallucinatedRefReason::UnknownDocument => Self::UnknownDocument,
            HallucinatedRefReason::UnknownSection => Self::UnknownSection,
            HallucinatedRefReason::UnknownTask => Self::UnknownTask,
        }
    }
}

/// A removed reference, by ids only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundedRefIssue {
    /// `doc:<id>`, `section:<docId>#<hash>`, `task:<id>` or `step:<key>`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Why it was removed.
    pub reason: GroundedRefIssueReason,
    /// The evidence item it was in.
    pub evidence_index: usize,
}

/// The cleaned output and what was taken out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundedSanitized {
    /// The output without unknown references and links.
    pub output: GroundedDecomposition,
    /// The removed references by evidence item (the draft's
    /// `hallucinated_ref` issue and audit event).
    pub hallucinated_refs: Vec<GroundedRefIssue>,
    /// How many links were replaced (the draft's `untrusted_link_removed`
    /// issue).
    pub links_removed: usize,
}

/// The schema's lengths, in UTF-16 units.
const MAX_TITLE: usize = 120;
const MAX_DELIVERABLE: usize = 300;
const MAX_DONE_CRITERIA: usize = 300;
const MAX_ASSUMPTION: usize = 200;
const MAX_QUESTION: usize = 300;
const MAX_STATEMENT: usize = 200;

/// Cuts `text` to at most `max` UTF-16 units without splitting a character.
pub(crate) fn truncate_code_units(mut text: String, max: usize) -> String {
    let mut units = 0;
    let mut cut = None;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            cut = Some(index);
            break;
        }
    }
    if let Some(index) = cut {
        text.truncate(index);
    }
    text
}

fn clean(text: &str, max: usize, removed: &mut usize) -> String {
    let free = neutralize_links(text);
    *removed += free.removed;
    truncate_code_units(free.text, max)
}

/// Cleans a note-grounded output (`sanitizeGroundedDecomposition`): evidence
/// citing a note or section that was not sent is removed, step keys that are
/// not in the draft are dropped from the evidence that remains (as are
/// repeated keys), every free text has its links replaced and is cut back to
/// the schema's length, and each removal is reported by ids, in evidence
/// order.
#[must_use]
pub fn sanitize_grounded_decomposition(
    output: GroundedDecomposition,
    index: &GroundingIndex,
) -> GroundedSanitized {
    let mut links_removed = 0;
    let steps: Vec<GroundedStep> = output
        .steps
        .into_iter()
        .map(|step| GroundedStep {
            title: clean(&step.title, MAX_TITLE, &mut links_removed),
            deliverable: clean(&step.deliverable, MAX_DELIVERABLE, &mut links_removed),
            done_criteria: clean(&step.done_criteria, MAX_DONE_CRITERIA, &mut links_removed),
            ..step
        })
        .collect();
    let step_keys: BTreeSet<&str> = steps.iter().map(|step| step.key.as_str()).collect();

    let mut hallucinated_refs = Vec::new();
    let mut evidence = Vec::new();
    for (evidence_index, item) in output.evidence.into_iter().enumerate() {
        if let Some(reason) = index.refuse(Some(&item.doc_id), Some(&item.section_hash), None) {
            let reference = match reason {
                HallucinatedRefReason::UnknownDocument => format!("doc:{}", item.doc_id),
                HallucinatedRefReason::UnknownSection => {
                    format!("section:{}#{}", item.doc_id, item.section_hash)
                }
                // Evidence names no task; the reference would print this.
                HallucinatedRefReason::UnknownTask => "task:undefined".to_owned(),
            };
            hallucinated_refs.push(GroundedRefIssue {
                reference,
                reason: reason.into(),
                evidence_index,
            });
            continue;
        }
        let mut keys: Vec<String> = Vec::new();
        for key in item.step_keys {
            if step_keys.contains(key.as_str()) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            } else {
                hallucinated_refs.push(GroundedRefIssue {
                    reference: format!("step:{key}"),
                    reason: GroundedRefIssueReason::UnknownStep,
                    evidence_index,
                });
            }
        }
        evidence.push(GroundedEvidence {
            statement: clean(&item.statement, MAX_STATEMENT, &mut links_removed),
            step_keys: keys,
            ..item
        });
    }
    hallucinated_refs.sort_by_key(|issue| issue.evidence_index);

    let assumptions = output
        .assumptions
        .iter()
        .map(|text| clean(text, MAX_ASSUMPTION, &mut links_removed))
        .collect();
    let questions_remaining = output
        .questions_remaining
        .iter()
        .map(|text| clean(text, MAX_QUESTION, &mut links_removed))
        .collect();
    GroundedSanitized {
        output: GroundedDecomposition {
            steps,
            assumptions,
            questions_remaining,
            evidence,
        },
        hallucinated_refs,
        links_removed,
    }
}
