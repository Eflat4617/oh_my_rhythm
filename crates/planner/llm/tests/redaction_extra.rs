//! An on-demand, larger comparison with the TypeScript reference:
//! `REDACTION_EXTRA=<file>` names the JSON-lines file of `[input, spans]`
//! that `tests/redaction-pack/export.mjs` writes when given the same variable
//! (docs/planner/README.md, "Redaction"). The committed pack is checked by
//! the library's tests; this one needs Node and the reference, so it is
//! ignored by default.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use ohmydate_llm::{RedactionSpan, redact_with_spans};
use serde_json::Value;

fn utf16_spans(text: &str, spans: &[RedactionSpan]) -> Vec<(u64, u64, String)> {
    let unit = |byte: usize| text[..byte].chars().map(char::len_utf16).sum::<usize>() as u64;
    spans
        .iter()
        .map(|span| {
            (
                unit(span.start),
                unit(span.end),
                span.kind.as_str().to_owned(),
            )
        })
        .collect()
}

#[test]
#[ignore = "needs REDACTION_EXTRA, written by tests/redaction-pack/export.mjs"]
fn an_extra_pack_matches_the_reference() {
    let path = std::env::var("REDACTION_EXTRA").expect("REDACTION_EXTRA names the extra pack");
    let pack = std::fs::read_to_string(path).unwrap();
    let mut cases = 0;
    let mut failures = Vec::new();
    for line in pack.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        let input = entry[0].as_str().unwrap();
        let expected: Vec<(u64, u64, String)> = entry[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| {
                (
                    span[0].as_u64().unwrap(),
                    span[1].as_u64().unwrap(),
                    span[2].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let actual = utf16_spans(input, &redact_with_spans(input).1);
        if actual != expected {
            failures.push(format!("{input:?}: expected {expected:?}, got {actual:?}"));
        }
        cases += 1;
    }
    assert!(cases > 0);
    assert!(
        failures.is_empty(),
        "{} of {cases} differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
