//! The planner's LLM layer (SERVER-SPEC §7; port of oh_my_date's
//! `packages/llm` at commit b7dbd54).
//!
//! This crate holds the provider [`port`] and its [`error`]s, the prompt and
//! schema [`registry`], output [`validate`]ion, the output [`contract`] every
//! structured prompt carries, the chat [`messages`] of a structured call,
//! per-prompt [`limits`], the deterministic [`fake`] provider, the
//! [`structured`] call, the consent and budget gate ([`policy`]) with its
//! [`spend`] ledger contract, the Chat Completions wire format ([`chat`]),
//! the [`redact`]ion of personal data and secrets, the untrusted-document
//! blocks ([`fence`]) user text travels in, the [`note_context`] a
//! decomposition is grounded on and the check of what the model cites from it
//! ([`grounded`]).
//!
//! It is pure code: no I/O, clock, randomness, network or async runtime.
//! Callers bring the transport (behind [`port::LlmPort`]), the timers
//! ([`timer::Timer`]), the ledger and the owner's access, and keep the store
//! lock off the network (PHASE3-PLAN §2.2).

pub mod chat;
pub mod contract;
pub mod error;
pub mod fake;
pub mod fence;
pub mod grounded;
pub mod json;
pub mod limits;
pub mod messages;
pub mod note_context;
pub mod policy;
pub mod port;
pub mod redact;
pub mod registry;
pub mod spend;
pub mod structured;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod timer;
pub mod validate;

#[cfg(test)]
mod chat_reference_tests;
#[cfg(test)]
mod fu54_tests;
#[cfg(test)]
mod injection_tests;
#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod structured_tests;
#[cfg(test)]
mod test_support;

pub use chat::{
    ChatCall, Completion, OPENCODE_SESSION_HEADER, Pricing, REFERENCE_DEEPSEEK_PRICING,
    ReasoningEffort, Reply, completions_url, effective_timeout_ms, interpret_reply,
    is_opencode_host, opencode_session_id, retry_delay_ms,
};
pub use contract::{
    ContractError, append_validation_errors, example_for_pattern, example_for_schema,
    render_output_contract, structured_system_prompt,
};
pub use error::{
    BudgetBlockReason, BudgetLimitKind, GatewayClassification, LlmError, LlmErrorCode,
    LlmErrorKind, Unavailable, UnavailableReason,
};
pub use fake::{FakeCall, FakeLlm, FakeResponse, fixture_key, hash_input};
pub use fence::{
    CappedBlock, FenceError, TRUNCATION_MARKER, redacted_block, truncate_utf8, untrusted_block,
    untrusted_block_capped,
};
pub use grounded::{
    EvidenceKind, GroundedDecomposition, GroundedEstimate, GroundedEvidence, GroundedRef,
    GroundedRefCandidate, GroundedRefIssue, GroundedRefIssueReason, GroundedRefPartition,
    GroundedSanitized, GroundedStep, GroundedStepKind, GroundingIndex, HallucinatedRefReason,
    LINK_REMOVED, LinkFreeText, neutralize_links, partition_grounded_refs,
    sanitize_grounded_decomposition,
};
pub use limits::{
    LimitError, PromptLimitOverrides, PromptLimits, effective_max_output_tokens,
    max_prompt_timeout_ms, prompt_limits_for,
};
pub use messages::{
    ChatMessage, MAX_REDACT_INPUT, Role, STRICT_JSON_INSTRUCTION, check_message_sizes,
    structured_content_bytes, structured_messages, with_strict_json_instruction,
};
pub use note_context::{
    DEFAULT_NOTE_CONTEXT_LIMITS, MAX_SECTION_HEADING, NOTE_CONTEXT_BUILDER_VERSION, NoteContext,
    NoteContextError, NoteContextLimits, NoteContextRequest, NoteContextSection, NoteDocument,
    NoteDocumentUsage, NoteExclusion, NoteExclusionReason, NoteSection, body_hash_of,
    build_note_context, escape_untrusted_content, note_block, note_terms, sanitize_untrusted_text,
    section_hash_of, split_note_sections,
};
pub use policy::{
    AccessSource, BudgetLimits, ConsentRecord, DEFAULT_BUDGET, OwnerAccess, PolicyLlm,
    PolicyOptions, SavedBudget,
};
pub use port::{AbortSignal, Aborted, LlmFuture, LlmPort, LlmRequest, LlmResponse, LlmUsage};
pub use redact::{
    RedactInputTooLarge, Redaction, RedactionCount, RedactionKind, RedactionReport, RedactionSpan,
    check_redact_input_size, merge_spans, redact, redact_into, redact_value, redact_with_spans,
};
pub use registry::{
    PROMPTS, Prompt, get_prompt, has_prompt, has_schema, list_prompt_keys, prompt_key,
    schema_id_for_prompt, schema_ids,
};
pub use spend::{
    BudgetRefusal, InMemorySpendLedger, LedgerError, ReserveInput, SettleInput, SettleReason,
    SpendLedger, SpendRow, SpendState, SpendTotals, SpendWindow, input_tokens_upper_bound,
    micro_usd_ceil, reservation_micro_usd, stale_reservation_threshold_ms,
    stale_reservation_threshold_with_fallback_ms,
};
pub use structured::{
    GatedPort, RunOptions, StructuredRequest, StructuredResult, Ungated, run_structured,
};
pub use timer::{Sleep, Timer};
pub use validate::{SchemaIssue, SchemaValidation, format_issues, validate_output};
