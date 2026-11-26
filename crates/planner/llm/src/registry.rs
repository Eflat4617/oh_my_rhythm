//! The prompt and schema registry (SERVER-SPEC §7.5; `prompt-registry.ts`,
//! `schema-registry.ts` and `PROMPT_SCHEMA_IDS` of `output-contract.ts`).
//!
//! Prompts live in `prompts/<id>/<version>.md` and schemas in
//! `schemas/llm.<id>.<version>.json`; both are compiled in with
//! `include_str!`, so nothing reads the filesystem at run time. The files
//! copied from oh_my_date (commit b7dbd54) are pinned byte for byte by
//! `tests/registry.rs`; a prompt the fork writes itself is added the same way:
//! a row here, its files, and its digest in that test, plus its key in
//! [`FORK_PROMPT_KEYS`] and its schema in [`FORK_SCHEMA_IDS`] (the reference
//! fixtures know only the copied files).
//!
//! Rule: a released prompt or schema file is never edited. Changing the
//! output shape is a new schema version; changing only the wording is a new
//! prompt version that names the schema of the version it extends.

use std::sync::OnceLock;

use jsonschema::{Draft, Validator};
use serde_json::Value;

use crate::contract;
use crate::error::LlmError;
use crate::json::Json;

/// A registered prompt version and the schema its output must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prompt {
    /// The prompt id, such as `decomposition`.
    pub id: &'static str,
    /// The version, such as `v4`.
    pub version: &'static str,
    /// The output schema (stated explicitly for every version).
    pub schema_id: &'static str,
    /// The prompt text, exactly as in its file.
    pub text: &'static str,
}

impl Prompt {
    /// `<id>@<version>`.
    #[must_use]
    pub fn key(&self) -> String {
        prompt_key(self.id, self.version)
    }
}

/// Every registered prompt, sorted by key.
///
/// Four are oh_my_date's product prompts (SERVER-SPEC §7.1):
/// `decomposition@v3` and `@v4` (the output-language versions of v1 and v2,
/// keeping their schemas) and the two note readers. Not copied (PHASE3-PLAN
/// §2.2, DECISIONS D32): `type_detection`, whose LLM call is not ported, the
/// older `decomposition` versions, and `questions`, `replan_explanation` and
/// `layout_suggestion`, which no product code calls. The fork wrote
/// `notice_requirements@v1` (PHASE4-PLAN §2.6, DECISIONS D44).
pub const PROMPTS: &[Prompt] = &[
    Prompt {
        id: "commitment_parse",
        version: "v1",
        schema_id: "llm.commitment_parse.v1",
        text: include_str!("../prompts/commitment_parse/v1.md"),
    },
    Prompt {
        id: "decomposition",
        version: "v3",
        schema_id: "llm.decomposition.v1",
        text: include_str!("../prompts/decomposition/v3.md"),
    },
    Prompt {
        id: "decomposition",
        version: "v4",
        schema_id: "llm.decomposition.v2",
        text: include_str!("../prompts/decomposition/v4.md"),
    },
    Prompt {
        id: "notice_requirements",
        version: "v1",
        schema_id: "llm.notice_requirements.v1",
        text: include_str!("../prompts/notice_requirements/v1.md"),
    },
    Prompt {
        id: "task_parse",
        version: "v1",
        schema_id: "llm.task_parse.v1",
        text: include_str!("../prompts/task_parse/v1.md"),
    },
];

/// Every registered schema: its id and source, sorted by id.
const SCHEMA_SOURCES: &[(&str, &str)] = &[
    (
        "llm.commitment_parse.v1",
        include_str!("../schemas/llm.commitment_parse.v1.json"),
    ),
    (
        "llm.decomposition.v1",
        include_str!("../schemas/llm.decomposition.v1.json"),
    ),
    (
        "llm.decomposition.v2",
        include_str!("../schemas/llm.decomposition.v2.json"),
    ),
    (
        "llm.notice_requirements.v1",
        include_str!("../schemas/llm.notice_requirements.v1.json"),
    ),
    (
        "llm.task_parse.v1",
        include_str!("../schemas/llm.task_parse.v1.json"),
    ),
];

/// The prompts the fork wrote itself, which have no TypeScript reference:
/// `tests/registry.rs` pins their files and system messages from this crate.
pub const FORK_PROMPT_KEYS: &[&str] = &["notice_requirements@v1"];

/// The schemas the fork wrote itself (see [`FORK_PROMPT_KEYS`]).
pub const FORK_SCHEMA_IDS: &[&str] = &["llm.notice_requirements.v1"];

/// `<prompt_id>@<version>`, the key `agent_run.prompt_id_version` records.
#[must_use]
pub fn prompt_key(prompt_id: &str, version: &str) -> String {
    format!("{prompt_id}@{version}")
}

/// The registered prompt `<prompt_id>@<version>`.
#[must_use]
pub fn find_prompt(prompt_id: &str, version: &str) -> Option<&'static Prompt> {
    PROMPTS
        .iter()
        .find(|prompt| prompt.id == prompt_id && prompt.version == version)
}

/// Whether `<prompt_id>@<version>` is registered.
#[must_use]
pub fn has_prompt(prompt_id: &str, version: &str) -> bool {
    find_prompt(prompt_id, version).is_some()
}

/// The text of `<prompt_id>@<version>`.
///
/// # Errors
///
/// [`LlmError`] `prompt_not_found` when it is not registered.
pub fn get_prompt(prompt_id: &str, version: &str) -> Result<&'static str, LlmError> {
    find_prompt(prompt_id, version)
        .map(|prompt| prompt.text)
        .ok_or_else(|| LlmError::prompt_not_found(prompt_id, version))
}

/// Every prompt key, sorted.
#[must_use]
pub fn list_prompt_keys() -> Vec<String> {
    let mut keys: Vec<String> = PROMPTS.iter().map(Prompt::key).collect();
    keys.sort();
    keys
}

/// The schema of `<prompt_id>@<version>`: the registered one, or
/// `llm.<id>.<version>` for a key that is not a registered prompt.
#[must_use]
pub fn schema_id_for_prompt(prompt_id: &str, version: &str) -> String {
    find_prompt(prompt_id, version).map_or_else(
        || format!("llm.{prompt_id}.{version}"),
        |prompt| prompt.schema_id.to_owned(),
    )
}

/// Every schema id, sorted.
#[must_use]
pub fn schema_ids() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = SCHEMA_SOURCES.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids
}

/// Whether `schema_id` is registered.
#[must_use]
pub fn has_schema(schema_id: &str) -> bool {
    SCHEMA_SOURCES.iter().any(|(id, _)| *id == schema_id)
}

/// The source text of a registered schema.
#[must_use]
pub fn schema_source(schema_id: &str) -> Option<&'static str> {
    SCHEMA_SOURCES
        .iter()
        .find(|(id, _)| *id == schema_id)
        .map(|(_, source)| *source)
}

/// A registered schema, compiled once: its validator, its rendered output
/// contract and its minimal valid example (JSON text).
pub(crate) struct Schema {
    pub(crate) id: &'static str,
    pub(crate) validator: Validator,
    pub(crate) contract: String,
    pub(crate) example: String,
}

impl Schema {
    /// Compiles one schema and checks that the renderer understands it and
    /// that its example is valid (the reference's tests check the same).
    pub(crate) fn build(id: &'static str, source: &str) -> Result<Self, String> {
        let ordered = Json::parse(source).map_err(|error| error.to_string())?;
        if ordered.get("$id").and_then(Json::as_str) != Some(id) {
            return Err(format!("$id of {id} does not name it"));
        }
        contract::check_keywords(&ordered).map_err(|error| error.to_string())?;
        let validator = compile(&ordered.to_value())?;
        let contract = contract::render(id, &ordered).map_err(|error| error.to_string())?;
        let example = contract::example(&ordered)
            .map_err(|error| error.to_string())?
            .stringify();
        let parsed: Value = serde_json::from_str(&example).map_err(|error| error.to_string())?;
        if !validator.is_valid(&parsed) {
            return Err(format!("the example of {id} does not match it"));
        }
        Ok(Self {
            id,
            validator,
            contract,
            example,
        })
    }
}

/// Compiles a schema the way the reference's Ajv does: draft-07 rules (Ajv's
/// default) and no formats.
pub(crate) fn compile(schema: &Value) -> Result<Validator, String> {
    jsonschema::options()
        .with_draft(Draft::Draft7)
        .build(schema)
        .map_err(|error| error.masked().to_string())
}

/// The compiled schema `schema_id`.
///
/// # Errors
///
/// [`LlmError`] `unknown_schema` when it is not registered.
///
/// # Panics
///
/// On first use, when a built-in schema does not compile, uses a keyword the
/// output contract cannot render, or has an invalid example: a build defect
/// the crate's tests catch.
pub(crate) fn schema(schema_id: &str) -> Result<&'static Schema, LlmError> {
    compiled()
        .iter()
        .find(|schema| schema.id == schema_id)
        .ok_or_else(|| LlmError::unknown_schema(schema_id))
}

fn compiled() -> &'static [Schema] {
    static COMPILED: OnceLock<Vec<Schema>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        SCHEMA_SOURCES
            .iter()
            .map(|(id, source)| match Schema::build(id, source) {
                Ok(schema) => schema,
                Err(error) => panic!("built-in LLM schema {id} is broken: {error}"),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_and_unique() {
        let keys: Vec<String> = PROMPTS.iter().map(Prompt::key).collect();
        assert_eq!(keys, list_prompt_keys());
        let ids: Vec<&str> = SCHEMA_SOURCES.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, schema_ids());
        let mut unique = ids.clone();
        unique.dedup();
        assert_eq!(unique, ids);
    }

    #[test]
    fn the_forks_own_entries_are_registered() {
        for key in FORK_PROMPT_KEYS {
            let (id, version) = key.split_once('@').unwrap();
            let prompt = find_prompt(id, version).unwrap();
            assert!(FORK_SCHEMA_IDS.contains(&prompt.schema_id), "{key}");
        }
        for id in FORK_SCHEMA_IDS {
            assert!(has_schema(id), "{id}");
        }
    }

    #[test]
    fn every_built_in_schema_compiles() {
        for id in schema_ids() {
            let schema = schema(id).unwrap();
            assert_eq!(schema.id, id);
            assert!(!schema.contract.is_empty());
        }
    }

    #[test]
    fn build_refuses_broken_schemas() {
        let cases = [
            ("llm.x.v1", "{", "EOF"),
            (
                "llm.x.v1",
                r#"{"$id": "llm.y.v1", "type": "object"}"#,
                "does not name it",
            ),
            (
                "llm.x.v1",
                r#"{"$id": "llm.x.v1", "type": "object", "properties": {"a": {"type": "string", "format": "email"}}}"#,
                "unsupported schema keyword format at a",
            ),
            (
                "llm.x.v1",
                r#"{"$id": "llm.x.v1", "type": "object", "properties": {"a": {"type": ["string", "null"]}}}"#,
                "unsupported schema type string,null",
            ),
            (
                "llm.x.v1",
                r#"{"$id": "llm.x.v1", "type": "object", "properties": {"a": {"type": "string", "pattern": "("}}}"#,
                "",
            ),
            (
                "llm.x.v1",
                r#"{"$id": "llm.x.v1", "type": "object", "required": ["a"], "properties": {"a": {"type": "string", "minLength": 3, "maxLength": 2}}}"#,
                "the example of llm.x.v1 does not match it",
            ),
        ];
        for (id, source, message) in cases {
            let error = Schema::build(id, source).err().unwrap();
            assert!(error.contains(message), "{source}: {error}");
        }
    }

    #[test]
    fn unknown_ids_are_errors() {
        assert_eq!(
            schema("llm.missing.v1").err(),
            Some(LlmError::unknown_schema("llm.missing.v1"))
        );
        assert_eq!(
            get_prompt("missing", "v1"),
            Err(LlmError::prompt_not_found("missing", "v1"))
        );
        assert_eq!(schema_source("llm.missing.v1"), None);
    }
}
