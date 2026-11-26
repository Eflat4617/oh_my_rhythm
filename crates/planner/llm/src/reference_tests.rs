//! The crate against the TypeScript reference: system messages, contracts,
//! examples, pattern examples, input hashes, the user message and validation
//! errors, as oh_my_date's `packages/llm` (commit b7dbd54) produced them
//! (`tests/fixtures/reference.json`; how it was made is in
//! `docs/planner/README.md`, "LLM layer"). The synthetic schemas in
//! `tests/fixtures/synthetic` exercise every keyword the renderer supports.

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::contract::{
    self, example_for_pattern, render_output_contract, structured_system_prompt,
};
use crate::fake::hash_input;
use crate::json::Json;
use crate::messages::structured_messages;
use crate::registry::{
    self, FORK_PROMPT_KEYS, FORK_SCHEMA_IDS, compile, list_prompt_keys, schema_id_for_prompt,
    schema_ids,
};
use crate::validate::validate_with;

const REFERENCE: &str = include_str!("../tests/fixtures/reference.json");

const SYNTHETIC: &[(&str, &str)] = &[
    (
        "llm.synthetic_mixed.v1",
        include_str!("../tests/fixtures/synthetic/llm.synthetic_mixed.v1.json"),
    ),
    (
        "llm.synthetic_open.v1",
        include_str!("../tests/fixtures/synthetic/llm.synthetic_open.v1.json"),
    ),
    (
        "llm.bad_keyword.v1",
        include_str!("../tests/fixtures/synthetic/llm.bad_keyword.v1.json"),
    ),
    (
        "llm.bad_ref.v1",
        include_str!("../tests/fixtures/synthetic/llm.bad_ref.v1.json"),
    ),
    (
        "llm.bad_union.v1",
        include_str!("../tests/fixtures/synthetic/llm.bad_union.v1.json"),
    ),
];

fn reference() -> Value {
    serde_json::from_str(REFERENCE).unwrap()
}

/// The registered prompts copied from the reference: the fork's own have no
/// reference (`tests/registry.rs` pins them).
fn copied_prompt_keys() -> Vec<String> {
    list_prompt_keys()
        .into_iter()
        .filter(|key| !FORK_PROMPT_KEYS.contains(&key.as_str()))
        .collect()
}

/// The registered schemas copied from the reference.
fn copied_schema_ids() -> Vec<&'static str> {
    schema_ids()
        .into_iter()
        .filter(|id| !FORK_SCHEMA_IDS.contains(id))
        .collect()
}

fn synthetic(id: &str) -> &'static str {
    SYNTHETIC.iter().find(|(name, _)| *name == id).unwrap().1
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

fn sorted(lines: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut lines: Vec<String> = lines.into_iter().collect();
    lines.sort();
    lines
}

#[test]
fn system_messages_are_the_references() {
    let reference = reference();
    let expected = reference["systemMessages"].as_object().unwrap();
    let mut keys: Vec<String> = expected.keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, copied_prompt_keys());
    for (key, pinned) in expected {
        let (id, version) = key.split_once('@').unwrap();
        let schema_id = schema_id_for_prompt(id, version);
        assert_eq!(schema_id, pinned["schemaId"].as_str().unwrap(), "{key}");
        let system = structured_system_prompt(id, version, &schema_id).unwrap();
        assert_eq!(
            system.encode_utf16().count() as u64,
            pinned["length"].as_u64().unwrap(),
            "{key}"
        );
        assert_eq!(
            sha256_hex(&system),
            pinned["sha256"].as_str().unwrap(),
            "{key}"
        );
    }
}

#[test]
fn contracts_and_examples_of_registered_schemas_are_the_references() {
    let reference = reference();
    for id in copied_schema_ids() {
        assert_eq!(
            render_output_contract(id).unwrap(),
            reference["contracts"][id].as_str().unwrap(),
            "{id}"
        );
        assert_eq!(
            registry::schema(id).unwrap().example,
            reference["examples"][id].as_str().unwrap(),
            "{id}"
        );
    }
}

#[test]
fn synthetic_contracts_examples_and_failures_are_the_references() {
    let reference = reference();
    for (id, source) in SYNTHETIC {
        let root = Json::parse(source).unwrap();
        match reference["renderErrors"][id].as_str() {
            Some(message) => {
                assert_eq!(
                    contract::render(id, &root).unwrap_err().to_string(),
                    message
                );
            }
            None => {
                assert_eq!(
                    contract::render(id, &root).unwrap(),
                    reference["contracts"][id].as_str().unwrap(),
                    "{id}"
                );
                assert_eq!(
                    contract::example(&root).unwrap().stringify(),
                    reference["examples"][id].as_str().unwrap(),
                    "{id}"
                );
                contract::check_keywords(&root).unwrap();
            }
        }
    }
}

#[test]
fn pattern_examples_and_failures_are_the_references() {
    let reference = reference();
    for pair in reference["patternExamples"].as_array().unwrap() {
        let pattern = pair[0].as_str().unwrap();
        assert_eq!(
            example_for_pattern(pattern).unwrap(),
            pair[1].as_str().unwrap()
        );
    }
    for (pattern, message) in reference["patternErrors"].as_object().unwrap() {
        assert_eq!(
            example_for_pattern(pattern).unwrap_err().to_string(),
            message.as_str().unwrap()
        );
    }
}

#[test]
fn input_hashes_are_the_references() {
    let reference = reference();
    let cases = reference["hashes"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        assert_eq!(
            hash_input(&case["input"]),
            case["hash"].as_str().unwrap(),
            "{}",
            case["input"]
        );
    }
}

#[test]
fn the_user_message_is_the_references() {
    let reference = reference();
    let case = &reference["userMessage"];
    // The input's keys are sorted at every level, so the map order of
    // `serde_json` (sorted or insertion) gives the same text.
    let [_, user] =
        structured_messages("task_parse", "v1", "llm.task_parse.v1", &case["input"]).unwrap();
    assert_eq!(user.content, case["content"].as_str().unwrap());
}

#[test]
fn validation_errors_are_the_references() {
    let reference = reference();
    let validation = reference["validation"].as_object().unwrap();
    let mut registered = 0;
    for (id, cases) in validation {
        let compiled;
        let validator = match registry::schema(id) {
            Ok(schema) => {
                registered += 1;
                &schema.validator
            }
            Err(_) => {
                compiled = compile(&serde_json::from_str(synthetic(id)).unwrap()).unwrap();
                &compiled
            }
        };
        for case in cases.as_array().unwrap() {
            let expected = sorted(
                case["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|line| line.as_str().unwrap().to_owned()),
            );
            let got = sorted(validate_with(validator, &case["input"]).errors());
            assert_eq!(got, expected, "{id}: {}", case["input"]);
        }
    }
    assert_eq!(registered, copied_schema_ids().len());
}
