//! The oracle pack: what the TypeScript reference's `redactWithSpans`
//! (oh_my_date b7dbd54) gave for curated cases, long repeated units and seeded
//! corpora (`tests/fixtures/redaction-pack.json`, made by
//! `tests/redaction-pack/export.mjs`; docs/planner/README.md, "Redaction").
//! The bar is zero mismatches, span for span and kind for kind.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use super::tables::{DECIMAL_DIGIT, DEFAULT_IGNORABLE, JS_WHITESPACE};
use super::test_corpus::{
    digest_line, gate_ab, gate_cases, gate_ws, gate_ws_runs, privacy_fuzz, repeat_to_size,
    sha256_hex, soup, utf16_spans,
};
use super::{RedactionKind, redact_with_spans};

pub(crate) static PACK: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../tests/fixtures/redaction-pack.json")).unwrap()
});

fn kind_named(name: &str) -> RedactionKind {
    RedactionKind::REPORT_ORDER
        .into_iter()
        .find(|kind| kind.as_str() == name)
        .unwrap_or_else(|| panic!("unknown kind {name}"))
}

fn ranges_of(value: &Value) -> Vec<(char, char)> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            let code = |index: usize| {
                char::from_u32(u32::try_from(pair[index].as_u64().unwrap()).unwrap()).unwrap()
            };
            (code(0), code(1))
        })
        .collect()
}

#[test]
fn the_unicode_tables_are_the_reference_runtimes() {
    let unicode = &PACK["unicode"];
    assert_eq!(ranges_of(&unicode["defaultIgnorable"]), DEFAULT_IGNORABLE);
    assert_eq!(ranges_of(&unicode["decimalDigit"]), DECIMAL_DIGIT);
    assert_eq!(ranges_of(&unicode["whitespace"]), JS_WHITESPACE);
}

/// Every scalar value whose NFKC differs from itself, as the pack lists them.
fn nfkc_lines(skip: &[u32]) -> (usize, String) {
    let mut lines = String::new();
    let mut changed = 0;
    for code in 0..0x11_0000_u32 {
        let Some(c) = char::from_u32(code) else {
            continue;
        };
        if skip.contains(&code) {
            continue;
        }
        let folded: Vec<char> = std::iter::once(c).nfkc().collect();
        if folded == [c] {
            continue;
        }
        changed += 1;
        let _ = write!(lines, "{code:x}:");
        for (index, unit) in folded.iter().enumerate() {
            let _ = write!(
                lines,
                "{}{:x}",
                if index > 0 { " " } else { "" },
                u32::from(*unit)
            );
        }
        lines.push('\n');
    }
    (changed, lines)
}

/// `unicode-normalization` 0.1.26 follows Unicode 18, the reference's Node
/// 24 Unicode 17. These 68 code points, all unassigned in Unicode 17, fold in
/// the port and stay as they are in the reference.
const NFKC_SKEW: &[u32] = &[
    0x0558, 0x058B, 0x058C, 0x209D, 0x209E, 0x209F, 0x107BB, 0x107BC, 0x107BD, 0x107BE, 0x107BF,
    0x1B123, 0x1B124, 0x1B125, 0x1B126, 0x1D6A6, 0x1DF95, 0x1DFCD, 0x1DFCE, 0x1DFCF, 0x1DFD0,
    0x1DFD1, 0x1DFD2, 0x1DFD3, 0x1DFD4, 0x1DFD5, 0x1DFD6, 0x1DFD7, 0x1DFD8, 0x1DFD9, 0x1DFDA,
    0x1DFDB, 0x1DFDC, 0x1DFDD, 0x1DFDE, 0x1DFDF, 0x1DFE0, 0x1DFE1, 0x1DFE2, 0x1DFE3, 0x1DFE4,
    0x1DFE5, 0x1DFE6, 0x1DFE7, 0x1DFE8, 0x1DFE9, 0x1DFEA, 0x1DFEB, 0x1DFEC, 0x1DFED, 0x1DFEE,
    0x1DFEF, 0x1DFF0, 0x1DFF1, 0x1DFF2, 0x1DFF3, 0x1DFF4, 0x1DFF5, 0x1DFF6, 0x1DFF7, 0x1DFF8,
    0x1DFF9, 0x1DFFA, 0x1DFFB, 0x1DFFC, 0x1DFFD, 0x1DFFE, 0x1DFFF,
];

#[test]
fn nfkc_folds_as_the_reference_runtime_does() {
    let unicode = &PACK["unicode"];
    assert_eq!(NFKC_SKEW.len(), 68);
    for &code in NFKC_SKEW {
        let c = char::from_u32(code).unwrap();
        assert_ne!(
            std::iter::once(c).nfkc().collect::<Vec<_>>(),
            [c],
            "{code:x} no longer folds"
        );
    }
    let (changed, lines) = nfkc_lines(NFKC_SKEW);
    assert_eq!(
        (changed, sha256_hex(&lines).as_str()),
        (
            usize::try_from(unicode["nfkcChanged"].as_u64().unwrap()).unwrap(),
            unicode["nfkcSha256"].as_str().unwrap()
        ),
        "NFKC tables differ from Node {}",
        PACK["node"]
    );
}

fn spans_of(text: &str) -> Vec<(usize, usize, RedactionKind)> {
    utf16_spans(text, &redact_with_spans(text).1)
}

#[test]
fn curated_cases_match_the_reference_span_for_span() {
    let cases = PACK["cases"].as_array().unwrap();
    assert!(cases.len() > 1_000);
    let mut failures = Vec::new();
    for case in cases {
        let input = case["input"].as_str().unwrap();
        let expected: Vec<(usize, usize, RedactionKind)> = case["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| {
                (
                    usize::try_from(span[0].as_u64().unwrap()).unwrap(),
                    usize::try_from(span[1].as_u64().unwrap()).unwrap(),
                    kind_named(span[2].as_str().unwrap()),
                )
            })
            .collect();
        let (redaction, spans) = redact_with_spans(input);
        let actual = utf16_spans(input, &spans);
        if actual != expected {
            failures.push(format!("{input:?}: expected {expected:?}, got {actual:?}"));
            continue;
        }
        // The text and the report follow from the spans.
        let mut text = String::new();
        let mut cursor = 0;
        let mut counts: HashMap<RedactionKind, usize> = HashMap::new();
        for span in &spans {
            text.push_str(&input[cursor..span.start]);
            text.push_str(span.kind.mask());
            cursor = span.end;
            *counts.entry(span.kind).or_default() += 1;
        }
        text.push_str(&input[cursor..]);
        assert_eq!(redaction.text, text, "{input:?}");
        let report: Vec<(RedactionKind, usize)> = redaction
            .report
            .iter()
            .map(|entry| (entry.kind, entry.count))
            .collect();
        let mut expected_report: Vec<(RedactionKind, usize)> = counts.into_iter().collect();
        expected_report
            .sort_by_key(|&(kind, _)| RedactionKind::REPORT_ORDER.iter().position(|&k| k == kind));
        assert_eq!(report, expected_report, "{input:?}");
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn long_repeated_units_match_the_reference() {
    let mut failures = Vec::new();
    for entry in PACK["repeated"].as_array().unwrap() {
        let unit = entry["unit"].as_str().unwrap();
        let size = usize::try_from(entry["size"].as_u64().unwrap()).unwrap();
        let text = repeat_to_size(unit, size);
        let (_, spans) = redact_with_spans(&text);
        let mut line = String::new();
        digest_line(&mut line, &text, &spans);
        let count = u64::try_from(spans.len()).unwrap();
        if (count, sha256_hex(&line).as_str())
            != (
                entry["spans"].as_u64().unwrap(),
                entry["sha256"].as_str().unwrap(),
            )
        {
            failures.push(format!("{}: {count} spans", entry["label"]));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Compares a generated corpus with the pack chunk by chunk: the inputs
/// first (the generator's port), then the inputs with their spans.
fn check_corpus(name: &str, texts: &[String]) {
    let corpus = &PACK["corpora"][name];
    let chunk = usize::try_from(corpus["chunk"].as_u64().unwrap()).unwrap();
    assert_eq!(
        u64::try_from(texts.len()).unwrap(),
        corpus["count"].as_u64().unwrap(),
        "{name}: corpus size"
    );
    for (index, part) in texts.chunks(chunk).enumerate() {
        let inputs: String = part.iter().map(|text| format!("{text}\n")).collect();
        assert_eq!(
            sha256_hex(&inputs),
            corpus["inputs"][index].as_str().unwrap(),
            "{name}: chunk {index} has other inputs than the reference's generator"
        );
        let mut lines = String::new();
        for text in part {
            digest_line(&mut lines, text, &redact_with_spans(text).1);
        }
        if sha256_hex(&lines) != corpus["results"][index].as_str().unwrap() {
            let first = part
                .iter()
                .find(|text| !text.is_empty())
                .map(|text| spans_of(text));
            panic!(
                "{name}: chunk {index} (cases {}..{}) differs from the reference; regenerate the pack with a dump to see which ({first:?})",
                index * chunk,
                index * chunk + part.len()
            );
        }
    }
}

#[test]
fn the_reference_fuzz_corpus_matches() {
    let texts: Vec<String> = privacy_fuzz().into_iter().map(|case| case.text).collect();
    check_corpus("privacy_fuzz", &texts);
}

#[test]
fn the_gate_corpora_match() {
    check_corpus(
        "gate_cases",
        &gate_cases()
            .into_iter()
            .map(|case| case.text)
            .collect::<Vec<_>>(),
    );
    check_corpus(
        "gate_ab",
        &gate_ab()
            .into_iter()
            .map(|case| case.text)
            .collect::<Vec<_>>(),
    );
    check_corpus("gate_ws", &gate_ws());
    check_corpus("gate_ws_runs", &gate_ws_runs());
}

fn fragments(name: &str) -> Vec<String> {
    PACK["soup"][name]
        .as_array()
        .unwrap()
        .iter()
        .map(|fragment| fragment.as_str().unwrap().to_owned())
        .collect()
}

fn soup_texts(fragments: &[String], offset: u32) -> Vec<String> {
    let settings = &PACK["soup"];
    let per_seed = usize::try_from(settings["perSeed"].as_u64().unwrap()).unwrap();
    let max = usize::try_from(settings["maxFragments"].as_u64().unwrap()).unwrap();
    settings["seeds"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|seed| {
            let seed = u32::try_from(seed.as_u64().unwrap()).unwrap() + offset;
            soup(fragments, seed, per_seed, max)
        })
        .collect()
}

#[test]
fn the_token_soup_matches() {
    check_corpus("soup", &soup_texts(&fragments("fragments"), 0));
}

#[test]
fn the_numeric_token_soup_matches() {
    let offset = u32::try_from(PACK["soup"]["digitSeedOffset"].as_u64().unwrap()).unwrap();
    check_corpus(
        "soup_digits",
        &soup_texts(&fragments("digitFragments"), offset),
    );
}
