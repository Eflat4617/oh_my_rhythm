//! The port against the reference: `tests/fixtures/note-context-reference.json`
//! holds what oh_my_date's `note-context.ts` and `grounded-output.ts` gave at
//! b7dbd54 (made by `tests/note-context/export.mjs`, see the crate README):
//! Node's Unicode tables for the term splitter, curated cases with their whole
//! results, and seeded corpora as chunked SHA-256 of the inputs and results.
//! The generators below rebuild the corpora from the fragment lists in the
//! file; the input digests show they make the same inputs.

use std::sync::OnceLock;

use serde_json::{Value, json};

use super::tables::{HAN, HANGUL, LETTER_OR_NUMBER};
use super::*;
use crate::grounded::{
    GroundedDecomposition, GroundedRefCandidate, GroundingIndex, neutralize_links,
    partition_grounded_refs, sanitize_grounded_decomposition,
};
use crate::json;
use crate::redact::test_corpus::{Mulberry32, index, int, sha256_hex};

fn pack() -> &'static Value {
    static PACK: OnceLock<Value> = OnceLock::new();
    PACK.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/note-context-reference.json"
        ))
        .unwrap()
    })
}

fn array(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .map(|item| string(item).to_owned())
        .collect()
}

fn ranges_of(value: &Value) -> Vec<(u32, u32)> {
    array(value)
        .iter()
        .map(|pair| {
            let pair = array(pair);
            (
                u32::try_from(pair[0].as_u64().unwrap()).unwrap(),
                u32::try_from(pair[1].as_u64().unwrap()).unwrap(),
            )
        })
        .collect()
}

fn table(ranges: &[(char, char)]) -> Vec<(u32, u32)> {
    ranges
        .iter()
        .map(|&(low, high)| (u32::from(low), u32::from(high)))
        .collect()
}

#[test]
fn the_tables_are_nodes() {
    let tables = &pack()["tables"];
    assert_eq!(tables["unicode"], "17.0");
    assert_eq!(
        table(LETTER_OR_NUMBER),
        ranges_of(&tables["letterOrNumber"])
    );
    assert_eq!(table(HANGUL), ranges_of(&tables["hangul"]));
    assert_eq!(table(HAN), ranges_of(&tables["han"]));
}

/// Lower case comes from Rust's standard library, whose Unicode version is
/// the toolchain's, not Node 24's (17). They may differ only on characters
/// one side has not assigned yet: Node leaves a character it does not know
/// as it is and outside `\p{L}\p{N}`, and so does Rust. With Rust 1.100
/// (newer Unicode) that is 20 code points, which Rust lower-cases and Node
/// does not.
#[test]
fn lower_case_is_nodes() {
    let mut expected = std::collections::BTreeMap::new();
    for entry in array(&pack()["tables"]["lowercase"]) {
        let entry = array(entry);
        let lower: String = array(&entry[1])
            .iter()
            .map(|cp| char::from_u32(u32::try_from(cp.as_u64().unwrap()).unwrap()).unwrap())
            .collect();
        expected.insert(u32::try_from(entry[0].as_u64().unwrap()).unwrap(), lower);
    }
    let mut skew = Vec::new();
    for c in (0..=0x10_FFFF).filter_map(char::from_u32) {
        let lower: String = c.to_lowercase().collect();
        let node = expected
            .get(&u32::from(c))
            .cloned()
            .unwrap_or_else(|| c.to_string());
        if lower != node {
            skew.push(c);
        }
    }
    for &c in &skew {
        let unknown_to_node =
            !super::tables::is_letter_or_number(c) && !expected.contains_key(&u32::from(c));
        let unknown_to_rust = c.to_lowercase().eq([c]) && !c.is_alphabetic() && !c.is_numeric();
        assert!(
            unknown_to_node || unknown_to_rust,
            "{:X}: Rust and Node lower-case it differently",
            u32::from(c)
        );
    }
    assert!(skew.len() < 100, "{skew:?}");
}

#[test]
fn the_generator_is_the_references() {
    let mut random = Mulberry32::new(1);
    for value in array(&pack()["tables"]["random"]) {
        let node = value.as_f64().unwrap() * 4_294_967_296.0;
        let port = random.next() * 4_294_967_296.0;
        assert!((node - port).abs() < 0.5, "{node} {port}");
    }
}

#[test]
fn curated_sections_are_the_references() {
    for case in array(&pack()["sections"]) {
        let input = string(&case["input"]);
        let sections = serde_json::to_value(split_note_sections(input)).unwrap();
        assert_eq!(sections, case["output"], "{input:?}");
    }
}

#[test]
fn curated_texts_are_the_references() {
    for case in array(&pack()["text"]) {
        let input = string(&case["input"]);
        assert_eq!(
            sanitize_untrusted_text(input),
            string(&case["sanitized"]),
            "{input:?}"
        );
        assert_eq!(
            escape_untrusted_content(input),
            string(&case["escaped"]),
            "{input:?}"
        );
    }
}

fn terms_record(text: &str) -> Value {
    let terms: Vec<String> = note_terms(text).into_iter().collect();
    if terms.len() <= 60 {
        json!(terms)
    } else {
        json!({ "count": terms.len(), "sha256": sha256_hex(&terms.join(",")) })
    }
}

#[test]
fn curated_terms_are_the_references() {
    for case in array(&pack()["terms"]) {
        let input = string(&case["input"]);
        assert_eq!(
            terms_record(input),
            case["terms"],
            "{}",
            &input[..input.len().min(80)]
        );
    }
}

#[test]
fn curated_links_are_the_references() {
    for case in array(&pack()["links"]) {
        let input = string(&case["input"]);
        let free = neutralize_links(input);
        assert_eq!(free.text, string(&case["text"]), "{input:?}");
        assert_eq!(
            free.removed as u64,
            case["removed"].as_u64().unwrap(),
            "{input:?}"
        );
    }
}

#[test]
fn hashes_are_the_references() {
    for case in array(&pack()["hashes"]) {
        let input = string(&case["input"]);
        assert_eq!(section_hash_of(input), string(&case["section"]));
        assert_eq!(body_hash_of(input), string(&case["body"]));
    }
    assert_eq!(pack()["builderVersion"], NOTE_CONTEXT_BUILDER_VERSION);
    let limits = &pack()["defaultLimits"];
    assert_eq!(
        [
            limits["byteBudget"].as_u64(),
            limits["maxSectionBytes"].as_u64(),
            limits["maxSections"].as_u64(),
            limits["maxDocuments"].as_u64(),
        ],
        [
            Some(DEFAULT_NOTE_CONTEXT_LIMITS.byte_budget as u64),
            Some(DEFAULT_NOTE_CONTEXT_LIMITS.max_section_bytes as u64),
            Some(DEFAULT_NOTE_CONTEXT_LIMITS.max_sections as u64),
            Some(DEFAULT_NOTE_CONTEXT_LIMITS.max_documents as u64),
        ]
    );
}

/// A request's documents, owned.
#[derive(Debug, Clone)]
struct OwnedDocument {
    id: String,
    owner_id: String,
    title: String,
    body_md: String,
    llm_allowed: bool,
    version: u32,
    updated_at: i64,
    deleted_at: Option<i64>,
}

impl OwnedDocument {
    fn from_json(value: &Value) -> Self {
        Self {
            id: string(&value["id"]).to_owned(),
            owner_id: string(&value["ownerId"]).to_owned(),
            title: string(&value["title"]).to_owned(),
            body_md: string(&value["bodyMd"]).to_owned(),
            llm_allowed: value["llmAllowed"].as_bool().unwrap(),
            version: u32::try_from(value["version"].as_u64().unwrap()).unwrap(),
            updated_at: value["updatedAt"].as_i64().unwrap(),
            deleted_at: value["deletedAt"].as_i64(),
        }
    }

    fn borrowed(&self) -> NoteDocument<'_> {
        NoteDocument {
            id: &self.id,
            owner_id: &self.owner_id,
            title: &self.title,
            body_md: &self.body_md,
            llm_allowed: self.llm_allowed,
            version: self.version,
            updated_at: self.updated_at,
            deleted_at: self.deleted_at,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "ownerId": self.owner_id,
            "title": self.title,
            "bodyMd": self.body_md,
            "llmAllowed": self.llm_allowed,
            "version": self.version,
            "updatedAt": self.updated_at,
            "deletedAt": self.deleted_at,
        })
    }
}

fn limits_from(value: &Value) -> NoteContextLimits {
    let field = |name: &str, default: usize| {
        value[name]
            .as_u64()
            .map_or(default, |limit| usize::try_from(limit).unwrap())
    };
    let defaults = NoteContextLimits::default();
    NoteContextLimits {
        byte_budget: field("byteBudget", defaults.byte_budget),
        max_section_bytes: field("maxSectionBytes", defaults.max_section_bytes),
        max_sections: field("maxSections", defaults.max_sections),
        max_documents: field("maxDocuments", defaults.max_documents),
    }
}

fn outcome(
    owner_id: &str,
    query: &str,
    documents: &[OwnedDocument],
    limits: NoteContextLimits,
) -> Value {
    let borrowed: Vec<NoteDocument<'_>> = documents.iter().map(OwnedDocument::borrowed).collect();
    match build_note_context(&NoteContextRequest {
        owner_id,
        query,
        documents: &borrowed,
        limits,
    }) {
        Ok(context) => json!({ "result": serde_json::to_value(&context).unwrap() }),
        Err(NoteContextError::InvalidLimit { .. }) => json!({ "error": "invalid_limit" }),
        Err(NoteContextError::InputTooLarge(_)) => json!({ "error": "too_large" }),
        Err(NoteContextError::InvalidAttribute { name }) => {
            json!({ "error": format!("attribute:{name}") })
        }
    }
}

#[test]
fn curated_contexts_are_the_references() {
    for case in array(&pack()["contexts"]) {
        let request = &case["request"];
        let documents: Vec<OwnedDocument> = array(&request["documents"])
            .iter()
            .map(OwnedDocument::from_json)
            .collect();
        let got = outcome(
            string(&request["ownerId"]),
            string(&request["query"]),
            &documents,
            limits_from(&request["limits"]),
        );
        let mut expected = case.clone();
        let expected = expected.as_object_mut().unwrap();
        expected.remove("name");
        expected.remove("request");
        assert_eq!(got, Value::Object(expected.clone()), "{}", case["name"]);
    }
}

fn index_of(sections: &Value, task_ids: &[String]) -> GroundingIndex {
    let mut index = GroundingIndex::default();
    for pair in array(sections) {
        let pair = array(pair);
        index.add_section(string(&pair[0]), string(&pair[1]));
    }
    for task_id in task_ids {
        index.add_task(task_id);
    }
    index
}

#[test]
fn curated_partitions_are_the_references() {
    for case in array(&pack()["partition"]) {
        let index = index_of(&case["sections"], &strings(&case["taskIds"]));
        let items: Vec<(usize, GroundedRefCandidate)> = array(&case["items"])
            .iter()
            .map(|item| GroundedRefCandidate {
                doc_id: item["docId"].as_str().map(str::to_owned),
                section_hash: item["sectionHash"].as_str().map(str::to_owned),
                task_id: item["taskId"].as_str().map(str::to_owned),
            })
            .enumerate()
            .collect();
        let candidates: Vec<GroundedRefCandidate> =
            items.iter().map(|(_, item)| item.clone()).collect();
        let partition = partition_grounded_refs(candidates, &index);
        let position = |wanted: &GroundedRefCandidate| {
            items.iter().find(|(_, item)| item == wanted).unwrap().0
        };
        let kept: Vec<usize> = partition.kept.iter().map(position).collect();
        let removed: Vec<Value> = partition
            .removed
            .iter()
            .map(|(item, reason)| json!([position(item), reason.as_str()]))
            .collect();
        assert_eq!(json!(kept), case["kept"], "{}", case["name"]);
        assert_eq!(json!(removed), case["removed"], "{}", case["name"]);
    }
}

#[test]
fn curated_grounded_outputs_are_the_references() {
    for case in array(&pack()["grounded"]) {
        let index = index_of(&case["sections"], &[]);
        let output = GroundedDecomposition::from_value(&case["output"]).unwrap();
        let result = serde_json::to_value(sanitize_grounded_decomposition(output, &index)).unwrap();
        assert_eq!(result, case["result"], "{}", case["name"]);
    }
}

// --- Seeded corpora.

const OWNER: &str = "owner-a";
const OTHER_OWNER: &str = "owner-b";
const T0: i64 = 1_762_905_600_000;
const NUL: char = '\u{0000}';

struct Fragments {
    term: Vec<String>,
    term_glue: Vec<String>,
    text: Vec<String>,
    text_glue: Vec<String>,
    md_prefix: Vec<String>,
    md_separator: Vec<String>,
    body: Vec<String>,
    title: Vec<String>,
    query: Vec<String>,
    doc_ids: Vec<String>,
    bad_ids: Vec<String>,
    grounded_text: Vec<String>,
    grounded_docs: Vec<String>,
    grounded_hashes: Vec<String>,
    step_keys: Vec<String>,
}

fn fragments() -> Fragments {
    let f = &pack()["corpora"]["fragments"];
    Fragments {
        term: strings(&f["term"]),
        term_glue: strings(&f["termGlue"]),
        text: strings(&f["text"]),
        text_glue: strings(&f["textGlue"]),
        md_prefix: strings(&f["mdPrefix"]),
        md_separator: strings(&f["mdSeparator"]),
        body: strings(&f["body"]),
        title: strings(&f["title"]),
        query: strings(&f["query"]),
        doc_ids: strings(&f["docIds"]),
        bad_ids: strings(&f["badIds"]),
        grounded_text: strings(&f["groundedText"]),
        grounded_docs: strings(&f["groundedDocs"]),
        grounded_hashes: strings(&f["groundedHashes"]),
        step_keys: strings(&f["stepKeys"]),
    }
}

/// The export script's helpers over the reference tests' PRNG.
struct Generator(Mulberry32);

impl Generator {
    fn new(seed: &str) -> Self {
        let seed = pack()["corpora"]["seeds"][seed].as_u64().unwrap();
        Self(Mulberry32::new(u32::try_from(seed).unwrap()))
    }

    fn random(&mut self) -> f64 {
        self.0.next()
    }

    fn pick<'a>(&mut self, values: &'a [String]) -> &'a str {
        let mut random = || self.0.next();
        &values[index(&mut random, values.len())]
    }

    fn int(&mut self, min: usize, max: usize) -> usize {
        let mut random = || self.0.next();
        int(&mut random, min, max)
    }

    fn words(&mut self, fragments: &[String], min: usize, max: usize) -> String {
        let count = self.int(min, max);
        let parts: Vec<&str> = (0..count).map(|_| self.pick(fragments)).collect();
        parts.join(" ")
    }

    fn glued(&mut self, fragments: &[String], glue: &[String], min: usize, max: usize) -> String {
        let count = self.int(min, max);
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(self.pick(fragments));
            text.push_str(self.pick(glue));
        }
        text
    }

    fn markdown(&mut self, f: &Fragments) -> String {
        let blocks = self.int(0, 7);
        let mut text = String::new();
        for _ in 0..blocks {
            text.push_str(self.pick(&f.md_prefix));
            text.push_str(&self.words(&f.body, 0, 12));
            text.push_str(self.pick(&f.md_separator));
        }
        text
    }
}

/// Compares the chunked digests of a corpus with the file's.
fn check_corpus(name: &str, inputs: &[String], results: &[String]) {
    let expected = &pack()["corpora"][name];
    let count = usize::try_from(expected["count"].as_u64().unwrap()).unwrap();
    let chunk = usize::try_from(expected["chunk"].as_u64().unwrap()).unwrap();
    assert_eq!(results.len(), count, "{name}");
    let digests = |lines: &[String]| -> Vec<String> {
        lines
            .chunks(chunk)
            .map(|part| sha256_hex(&part.concat()))
            .collect()
    };
    for (what, lines) in [("inputs", inputs), ("results", results)] {
        let got = digests(lines);
        let want = strings(&expected[what]);
        assert_eq!(got.len(), want.len(), "{name} {what}");
        if let Some(chunk_index) = got
            .iter()
            .zip(&want)
            .position(|(left, right)| left != right)
        {
            panic!(
                "{name} {what}: chunk {chunk_index} (cases {} to {}) differs from the reference",
                chunk_index * chunk,
                (chunk_index + 1) * chunk - 1
            );
        }
    }
}

fn corpus_count(name: &str) -> usize {
    usize::try_from(pack()["corpora"]["counts"][name].as_u64().unwrap()).unwrap()
}

#[test]
fn the_term_corpus_is_the_references() {
    let f = fragments();
    let mut generator = Generator::new("terms");
    let mut inputs = Vec::new();
    let mut results = Vec::new();
    for _ in 0..corpus_count("terms") {
        let text = generator.glued(&f.term, &f.term_glue, 1, 10);
        let terms: Vec<String> = note_terms(&text).into_iter().collect();
        inputs.push(format!("{text}\n"));
        results.push(format!("{text}{NUL}{}\n", terms.join(",")));
    }
    check_corpus("terms", &inputs, &results);
}

#[test]
fn the_section_corpus_is_the_references() {
    let f = fragments();
    let mut generator = Generator::new("sections");
    let mut inputs = Vec::new();
    let mut results = Vec::new();
    for _ in 0..corpus_count("sections") {
        let text = generator.markdown(&f);
        let sections = json::canonical(&serde_json::to_value(split_note_sections(&text)).unwrap());
        inputs.push(format!("{text}\n"));
        results.push(format!("{text}{NUL}{sections}\n"));
    }
    check_corpus("sections", &inputs, &results);
}

#[test]
fn the_text_corpus_is_the_references() {
    let f = fragments();
    let mut generator = Generator::new("text");
    let mut inputs = Vec::new();
    let mut results = Vec::new();
    for _ in 0..corpus_count("text") {
        let text = generator.glued(&f.text, &f.text_glue, 1, 12);
        let free = neutralize_links(&text);
        inputs.push(format!("{text}\n"));
        results.push(format!(
            "{text}{NUL}{}{NUL}{}{NUL}{}{NUL}{}\n",
            sanitize_untrusted_text(&text),
            escape_untrusted_content(&text),
            free.text,
            free.removed
        ));
    }
    check_corpus("text", &inputs, &results);
}

#[test]
fn the_context_corpus_is_the_references() {
    let f = fragments();
    let mut generator = Generator::new("contexts");
    let mut inputs = Vec::new();
    let mut results = Vec::new();
    for _ in 0..corpus_count("contexts") {
        let count = generator.int(0, 6);
        let mut documents: Vec<OwnedDocument> = Vec::new();
        for index in 0..count {
            let roll = generator.random();
            let id = if index > 0 && roll < 0.08 {
                let other = generator.int(0, index - 1);
                documents[other].id.clone()
            } else if roll < 0.11 {
                generator.pick(&f.bad_ids).to_owned()
            } else {
                f.doc_ids[index].clone()
            };
            let owner_id = if generator.random() < 0.08 {
                OTHER_OWNER
            } else {
                OWNER
            };
            let llm_allowed = generator.random() >= 0.08;
            let offset = i64::try_from(index).unwrap();
            let deleted_at = (generator.random() < 0.06).then_some(T0 + offset);
            let title = generator.words(&f.title, 0, 5);
            let body_md = generator.markdown(&f);
            let version = u32::try_from(generator.int(1, 5)).unwrap();
            documents.push(OwnedDocument {
                id,
                owner_id: owner_id.to_owned(),
                title,
                body_md,
                llm_allowed,
                version,
                updated_at: T0 + offset,
                deleted_at,
            });
        }
        let query = generator.words(&f.query, 0, 8);
        let (limits, limits_json) = if generator.random() < 0.5 {
            let byte_budget = generator.int(1, 3_000);
            let max_section_bytes = generator.int(1, 900);
            let max_sections = generator.int(1, 12);
            let max_documents = generator.int(1, 6);
            (
                NoteContextLimits {
                    byte_budget,
                    max_section_bytes,
                    max_sections,
                    max_documents,
                },
                json!({
                    "byteBudget": byte_budget,
                    "maxSectionBytes": max_section_bytes,
                    "maxSections": max_sections,
                    "maxDocuments": max_documents,
                }),
            )
        } else {
            (NoteContextLimits::default(), json!({}))
        };
        let request = json!({
            "ownerId": OWNER,
            "query": query,
            "documents": documents.iter().map(OwnedDocument::to_json).collect::<Vec<_>>(),
            "limits": limits_json,
        });
        inputs.push(format!("{}\n", json::canonical(&request)));
        results.push(format!(
            "{}\n",
            json::canonical(&outcome(OWNER, &query, &documents, limits))
        ));
    }
    check_corpus("contexts", &inputs, &results);
}

#[test]
fn the_grounded_corpus_is_the_references() {
    let f = fragments();
    let mut generator = Generator::new("grounded");
    let mut inputs = Vec::new();
    let mut results = Vec::new();
    for _ in 0..corpus_count("grounded") {
        let mut sections = Vec::new();
        for _ in 0..generator.int(0, 4) {
            let doc_id = generator.pick(&f.grounded_docs).to_owned();
            let section_hash = generator.pick(&f.grounded_hashes).to_owned();
            sections.push(json!([doc_id, section_hash]));
        }
        let text =
            |generator: &mut Generator| generator.glued(&f.grounded_text, &f.text_glue, 0, 6);
        let mut steps = Vec::new();
        for _ in 0..generator.int(1, 4) {
            let key = generator.pick(&f.step_keys).to_owned();
            let title = text(&mut generator);
            let deliverable = text(&mut generator);
            let done_criteria = text(&mut generator);
            let kinds = ["prep", "work", "review", "buffer"].map(str::to_owned);
            let kind = generator.pick(&kinds).to_owned();
            let p50 = generator.int(5, 60);
            let p90 = generator.int(60, 240);
            let splittable = generator.random() < 0.5;
            steps.push(json!({
                "key": key,
                "title": title,
                "deliverable": deliverable,
                "doneCriteria": done_criteria,
                "kind": kind,
                "estimate": { "p50Minutes": p50, "p90Minutes": p90 },
                "dependsOn": [],
                "splittable": splittable,
            }));
        }
        let assumptions: Vec<String> = (0..generator.int(0, 3))
            .map(|_| text(&mut generator))
            .collect();
        let questions: Vec<String> = (0..generator.int(0, 3))
            .map(|_| text(&mut generator))
            .collect();
        let mut evidence = Vec::new();
        for _ in 0..generator.int(0, 5) {
            let kind = if generator.random() < 0.5 {
                "fact"
            } else {
                "inference"
            };
            let doc_id = generator.pick(&f.grounded_docs).to_owned();
            let section_hash = generator.pick(&f.grounded_hashes).to_owned();
            let statement = text(&mut generator);
            let keys: Vec<String> = (0..generator.int(0, 4))
                .map(|_| generator.pick(&f.step_keys).to_owned())
                .collect();
            evidence.push(json!({
                "kind": kind,
                "docId": doc_id,
                "sectionHash": section_hash,
                "statement": statement,
                "stepKeys": keys,
            }));
        }
        let output = json!({
            "steps": steps,
            "assumptions": assumptions,
            "questionsRemaining": questions,
            "evidence": evidence,
        });
        let sections = Value::Array(sections);
        inputs.push(format!(
            "{}\n",
            json::canonical(&json!({ "sections": sections, "output": output }))
        ));
        let decomposition = GroundedDecomposition::from_value(&output).unwrap();
        let sanitized = sanitize_grounded_decomposition(decomposition, &index_of(&sections, &[]));
        results.push(format!(
            "{}\n",
            json::canonical(&serde_json::to_value(sanitized).unwrap())
        ));
    }
    check_corpus("grounded", &inputs, &results);
}
