//! The reference's `privacy-gate.test.ts` (FU-38c GB-1): the independent
//! oracle (`privacy-oracle.ts`, ported with the `regex` crate and checked
//! against the reference oracle's output), no per-glyph regressions against
//! the frozen FU-32 snapshot (its spans are in the pack: the snapshot is a
//! second scanner, not ported), the seeded corpora, and the named repros.
//! Tables come from the reference file. The opt-in timing gates count steps.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::pack_tests::PACK;
use super::tables::is_default_ignorable;
use super::test_corpus::{
    ADR_OUT_OF_SCOPE_CASES, WHITESPACE_TOKENS, coverage, coverage_of_ranges, gate_ab, gate_cases,
    gate_ws, gate_ws_runs, is_oracle_must_mask_exception, is_out_of_scope_generated,
    long_github_pat, long_sk_project, repeat_to_size, sha256_hex, uncovered, units, utf16_len,
    utf16_spans,
};
use super::tests::assert_linear;
use super::{
    MAX_REDACT_INPUT, RedactionCount, RedactionKind, check_redact_input_size, redact,
    redact_with_spans,
};
use RedactionKind::{ApiKey, Email, Phone, Rrn};

fn s(text: &str) -> String {
    text.to_owned()
}

// --- The independent oracle.

/// JavaScript's `\s` as a class body.
const WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// The oracle's shapes, written from scratch in the reference (not the
/// scanner's); `\d` is ASCII there.
static ORACLE_SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63}){1,4}",
        r"(?:AKIA|ASIA)[A-Z0-9]{16}",
        r"(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}",
        r"(?:sk|tk|pk)[-_][A-Za-z0-9_-]{8,}",
        r"xox[baprs]-[A-Za-z0-9-]{10,}",
        r"glpat-[A-Za-z0-9_-]{20,}",
        r"(?:Bearer|bearer)[{S}]+[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
        r"[0-9]{6}[-. /{S}]?[1-8][0-9]{6}",
        r"\+[0-9]{1,3}[{S}.-]?\(0\)[{S}.-]?[0-9]{1,2}[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"\(\+[0-9]{1,3}\)[{S}.-]?[0-9]{1,2}[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"(?:00(?:82|[1-9][0-9]{0,2}[{S}.-]?82)|82)[{S}.-]?(?:\(0\)[{S}.-]?)?0?[0-9]{1,2}[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"\+[0-9]{1,3}(?:[{S}.-]?(?:\([{S}]?[0-9]{1,5}[{S}]?\)|[0-9]{2,4})){2,4}",
        r"\+[0-9]{8,15}",
        r"\([{S}]?0(?:1[016789]|2|[3-6][1-5]|50[0-9]?|70|80)[{S}]?\)[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"(?:01[016789]|070|080)[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"050[0-9]?[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
        r"0(?:2|[3-6][1-5])[{S}.-]?[0-9]{3,4}[{S}.-]?[0-9]{4}",
    ]
    .iter()
    .map(|shape| Regex::new(&format!("^(?:{})", shape.replace("{S}", WS))).unwrap())
    .collect()
});

/// `oracleCoverage`: NFKC once, then every shape anchored at every start;
/// the first shape that matches wins. UTF-16 coverage of the original.
fn oracle_coverage(text: &str) -> Vec<bool> {
    let mut normalized = String::new();
    // Normalised byte offset of each character -> its original UTF-16 range.
    let mut origin: Vec<(usize, usize, usize)> = Vec::new();
    let mut unit = 0;
    for c in text.chars() {
        let start = unit;
        unit += c.len_utf16();
        if is_default_ignorable(c) {
            continue;
        }
        for folded in std::iter::once(c).nfkc() {
            origin.push((normalized.len(), start, unit));
            normalized.push(folded);
        }
    }
    let mut covered = vec![false; utf16_len(text)];
    for (index, &(byte, start, _)) in origin.iter().enumerate() {
        let rest = &normalized[byte..];
        let Some(found) = ORACLE_SHAPES.iter().find_map(|shape| shape.find(rest)) else {
            continue;
        };
        if found.end() == 0 {
            continue;
        }
        // The matched shapes are ASCII and BMP whitespace: one unit a char.
        let last = index + rest[..found.end()].chars().count() - 1;
        let end = origin[last].2;
        covered[start..end].fill(true);
    }
    covered
}

fn ranges(covered: &[bool]) -> String {
    let mut out = Vec::new();
    let mut index = 0;
    while index < covered.len() {
        if covered[index] {
            let start = index;
            while index < covered.len() && covered[index] {
                index += 1;
            }
            out.push(format!("{start}-{index}"));
        } else {
            index += 1;
        }
    }
    out.join(",")
}

#[test]
fn the_oracle_port_matches_the_reference_oracle() {
    let lines: String = gate_cases()
        .iter()
        .map(|case| format!("{}\0{}\n", case.text, ranges(&oracle_coverage(&case.text))))
        .collect();
    assert_eq!(
        sha256_hex(&lines),
        PACK["oracle"]["gate_cases"].as_str().unwrap()
    );
}

#[test]
fn the_gate_corpus_is_non_trivial_and_deterministic() {
    let cases = gate_cases();
    assert!(cases.len() > 200);
    let again: Vec<String> = gate_cases().into_iter().map(|case| case.text).collect();
    assert_eq!(
        again,
        cases
            .iter()
            .map(|case| case.text.clone())
            .collect::<Vec<_>>()
    );
    for name in ADR_OUT_OF_SCOPE_CASES {
        assert!(cases.iter().any(|case| case.name == name), "{name}");
    }
}

#[test]
fn the_scanner_masks_every_core_glyph_the_independent_oracle_finds() {
    let mut failures = Vec::new();
    for case in gate_cases() {
        if is_oracle_must_mask_exception(&case.name) {
            continue;
        }
        let (result, spans) = redact_with_spans(&case.text);
        let leaked = uncovered(&case.text, &spans);
        if !leaked.is_empty() || result.report.is_empty() {
            failures.push(format!("{} {:?} leaked={leaked:?}", case.name, case.text));
            continue;
        }
        let covered = coverage(&case.text, &spans);
        let oracle = oracle_coverage(&case.text);
        for &(start, end) in &case.core {
            for index in start..end {
                if !oracle[index] {
                    failures.push(format!("{} oracle missed core glyph {index}", case.name));
                    break;
                }
                if !covered[index] {
                    failures.push(format!("{} scanner missed core glyph {index}", case.name));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Glyphs the FU-32 snapshot covered that the scanner leaves uncovered.
fn regressions(
    texts: &[(String, String)],
    snapshot: &str,
    skip: impl Fn(&str) -> bool,
) -> Vec<String> {
    let spans = PACK["fu32"][snapshot].as_array().unwrap();
    assert_eq!(spans.len(), texts.len(), "{snapshot}");
    let mut failures = Vec::new();
    for ((name, text), snapshot) in texts.iter().zip(spans) {
        if skip(name) {
            continue;
        }
        let before = coverage_of_ranges(utf16_len(text), snapshot.as_str().unwrap());
        let now = coverage(text, &redact_with_spans(text).1);
        if let Some(index) = (0..before.len()).find(|&index| before[index] && !now[index]) {
            failures.push(format!("{name} regressed glyph {index} of {text:?}"));
        }
    }
    failures
}

#[test]
fn no_per_glyph_recall_regressions_against_the_frozen_fu32_snapshot() {
    let cases: Vec<(String, String)> = gate_cases()
        .into_iter()
        .map(|case| (case.name, case.text))
        .collect();
    let failures = regressions(&cases, "gate_cases", |name| {
        ADR_OUT_OF_SCOPE_CASES.contains(&name)
    });
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn seeded_216k_style_classes_have_no_regressions_against_fu32() {
    let cases: Vec<(String, String)> = gate_ab()
        .into_iter()
        .map(|case| (case.name, case.text))
        .collect();
    assert!(cases.len() > 2_000);
    let failures = regressions(&cases, "gate_ab", is_out_of_scope_generated);
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn seeded_whitespace_contexts_have_no_regressions_against_fu32() {
    let cases: Vec<(String, String)> = gate_ws()
        .into_iter()
        .enumerate()
        .map(|(index, text)| (format!("ws {index}"), text))
        .collect();
    assert_eq!(cases.len(), 2_400);
    let failures = regressions(&cases, "gate_ws", |_| false);
    assert!(failures.is_empty(), "{failures:#?}");
}

// --- Named repros.

fn repros() -> Vec<String> {
    vec![
        s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷"),
        s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷\u{200B}⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷"),
        s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷\u{200C}⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷"),
        s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷\u{00AD}⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷"),
        s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷ ⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷"),
        s("⁰¹⁰¹²³⁴⁵⁶⁷⁸\u{200B}900101-1234567"),
        s("⁰¹⁰¹²³⁴⁵⁶⁷⁸\u{200C}900101-1234567"),
        s("⁰¹⁰¹²³⁴⁵⁶⁷⁸\u{00AD}900101-1234567"),
        s("⁰¹⁰¹²³⁴⁵⁶⁷⁸900101-1234567"),
        s("⁴³⁶⁰¹⁰⁸⁷⁵³⁷⁵⁸\u{200B}019-1463-3169"),
        s("₁₂₄₀₅₂₅₇₄₄₇₃₃\u{00AD}031-7225-9762"),
        s("⁰³¹⁶⁷⁵⁷⁴⁹¹①"),
        s("⁰²¹²³⁴⁵⁶⁷①"),
        s("⁰¹⁰-¹²³⁴-⁵⁶⁷⑧"),
        s("0318403770⑳"),
        s("(02)6193273⑳"),
    ]
}

#[test]
fn fu38_repros_mask_every_digit_glyph() {
    for input in repros() {
        let (result, spans) = redact_with_spans(&input);
        assert_eq!(uncovered(&input, &spans), Vec::<String>::new(), "{input:?}");
        assert!(!result.report.is_empty(), "{input:?}");
    }
}

#[test]
fn repro_spans_map_back_to_original_coordinates_without_splitting_glyphs() {
    for input in repros() {
        let (result, spans) = redact_with_spans(&input);
        for span in &spans {
            assert!(
                span.start < span.end && span.end <= input.len(),
                "{input:?}"
            );
            assert!(input.is_char_boundary(span.start) && input.is_char_boundary(span.end));
        }
        assert!(!result.text.contains("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷⁹⁰⁰¹⁰¹"));
    }
}

#[test]
fn precision_negatives_stay_unmasked() {
    for input in [
        s("E=mc²"),
        s("x₁…x₁₀"),
        s("결과¹²³"),
        s("²⁰²⁶"),
        s("H₂O"),
        s("10⁻¹²³⁴"),
        s("x² + y² = z²"),
        s("a₁ + a₂ + a₃"),
        s("301017393922089022553716133087249092"),
        s("order 0101234567890123456789012"),
        s("3.14159265358979323846264338"),
    ] {
        let result = redact(&input);
        assert_eq!(
            (result.text.as_str(), result.report.len()),
            (input.as_str(), 0)
        );
    }
}

/// FU-38R-1 LOW: a separated shape ends before an attached superscript
/// suffix; a separator-less all-super run can absorb it.
#[test]
fn the_attached_superscript_suffix_tradeoff_is_pinned() {
    assert_eq!(redact("010-1234-5678²").text, "[REDACTED_PHONE]²");
    assert_eq!(redact("900101-1234567²").text, "[REDACTED_RRN]²");
    assert_eq!(redact("⁰¹⁰-¹²³⁴-⁵⁶⁷⁸²").text, "[REDACTED_PHONE]²");
    assert_eq!(redact("⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷²").text, "[REDACTED_RRN]²");
    assert_eq!(redact("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷²").text, "[REDACTED_RRN]");
}

/// No letter or digit of a key run may survive.
fn leaked_word_glyphs(text: &str) -> Vec<usize> {
    let covered = coverage(text, &redact_with_spans(text).1);
    units(text)
        .into_iter()
        .enumerate()
        .filter(|&(index, unit)| {
            char::from_u32(u32::from(unit)).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                && !covered[index]
        })
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn realistic_keys_joined_by_stripped_characters_are_masked() {
    let sk = long_sk_project();
    let pat = long_github_pat();
    for joiner in [
        s("\u{200B}"),
        s("\u{200C}"),
        s("\u{00AD}"),
        s("\u{2060}"),
        s("\u{FEFF}"),
    ] {
        let pair = format!("{sk}{joiner}{sk}");
        assert_eq!(leaked_word_glyphs(&pair), Vec::<usize>::new(), "{joiner:?}");
        assert!(!redact(&pair).text.contains("sk-proj-"));

        let with_word = format!("{sk}{joiner}{}", "w".repeat(120));
        let result = redact(&with_word);
        assert!(!result.report.is_empty(), "{joiner:?}");
        assert!(!result.text.contains("sk-proj-") && !result.text.contains("Ab3Ab3"));

        let triple = format!("{pat}{joiner}{pat}{joiner}{pat}");
        assert_eq!(
            leaked_word_glyphs(&triple),
            Vec::<usize>::new(),
            "{joiner:?}"
        );
        assert!(!redact(&triple).text.contains("github_pat_"));
    }
}

#[test]
fn over_cap_key_bodies_are_masked_not_rejected() {
    for input in [
        ["sk-", "b".repeat(257).as_str()].concat(),
        ["ghp_", "b".repeat(257).as_str()].concat(),
        ["xoxb-", "b".repeat(257).as_str()].concat(),
        ["glpat-", "b".repeat(257).as_str()].concat(),
        ["sk-", "b".repeat(600).as_str()].concat(),
        ["ghp_", "b".repeat(600).as_str()].concat(),
        ["xoxb-", "b".repeat(600).as_str()].concat(),
        ["glpat-", "b".repeat(600).as_str()].concat(),
    ] {
        assert_eq!(leaked_word_glyphs(&input), Vec::<usize>::new(), "{input}");
        assert_eq!(
            redact(&input).report,
            [RedactionCount {
                kind: ApiKey,
                count: 1
            }]
        );
    }
}

#[test]
fn long_whitespace_separator_runs_still_mask() {
    for input in [
        ["tel 010", " ".repeat(33).as_str(), "1234-5678"].concat(),
        ["900101", " ".repeat(40).as_str(), "-1234567"].concat(),
        ["주민번호: 900101-\n", " ".repeat(40).as_str(), "1234567"].concat(),
        ["010", "\u{3000}".repeat(33).as_str(), "1234\u{3000}5678"].concat(),
        [
            "Bearer",
            " ".repeat(33).as_str(),
            "eyJhbGciOi.eyJzdWIiOi.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
        ]
        .concat(),
    ] {
        let (result, spans) = redact_with_spans(&input);
        assert_eq!(uncovered(&input, &spans), Vec::<String>::new(), "{input:?}");
        assert!(!result.report.is_empty(), "{input:?}");
    }
}

#[test]
fn random_whitespace_runs_of_length_1_to_80_never_lose_masking() {
    let inputs = gate_ws_runs();
    assert_eq!(inputs.len(), 80 * 15);
    let failures: Vec<&String> = inputs
        .iter()
        .filter(|input| {
            let (result, spans) = redact_with_spans(input);
            result.report.is_empty() || !uncovered(input, &spans).is_empty()
        })
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn international_phones_with_a_one_digit_area_mask() {
    for input in [
        s("+82-2-1234-5678"),
        s("+82 2 1234 5678"),
        s("+82-2-123-4567"),
        s("+81 3-1234-5678"),
        s("+33 1 23 45 67 89"),
    ] {
        let result = redact(&input);
        assert_eq!(result.text, "[REDACTED_PHONE]", "{input}");
        assert_eq!(
            result.report,
            [RedactionCount {
                kind: Phone,
                count: 1
            }]
        );
    }
}

/// FU-38cR2 HIGH: every one of these was masked by FU-32.
#[test]
fn cc_glued_and_stripped_joined_groups_keep_fu32_recall() {
    let inputs = vec![
        s("+82 1012345678"),
        s("+82-1012345678"),
        s("+82 10 12345678"),
        s("+82-10-12345678"),
        s("+82 31-12345678"),
        s("+82-3112345678"),
        s("+1 4155552671"),
        s("+1 415-5552671"),
        s("+44 2071838750"),
        s("+44 20 71838750"),
        s("+49 30 12345678"),
        s("+81-90-12345678"),
        s("+86 13812345678"),
        s("+33 612345678"),
        s("+61 412345678"),
        s("+65 91234567"),
        s("+852 91234567"),
        s("tel +82 1012345678."),
        s("전화: +82-1012345678"),
        s("+82-2\u{00AD}9007\u{00AD}2208"),
        s("+82 2\u{200B}1386\u{200B}3726"),
        s("+82-31\u{200B}020\u{200B}6052"),
        s("+82 10\u{200C}1234..5678"),
        s("+82 10\u{2060}1234..5678"),
        s("+82-10-1234\u{200B}5678"),
    ];
    for input in &inputs {
        let (result, spans) = redact_with_spans(input);
        assert_eq!(uncovered(input, &spans), Vec::<String>::new(), "{input:?}");
        assert!(!result.report.is_empty(), "{input:?}");
    }
    let cases: Vec<(String, String)> = inputs
        .iter()
        .map(|input| (input.clone(), input.clone()))
        .collect();
    let failures = regressions(&cases, "cc_regression", |_| false);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// FU-38cR2 LOW: the 1-digit-area pattern must not mask short `+` numerics.
#[test]
fn short_plus_numerics_stay_unmasked() {
    for input in [
        s("+1 2 2026"),
        s("+1 2 2026-11-11"),
        s("+1 2-12-2026"),
        s("+5 1 23 45"),
        s("+1 2 34 56"),
        s("+1 2 3456"),
        s("+12 3 4567"),
        s("+44 1 234"),
        s("+9 9 99 99"),
    ] {
        let result = redact(&input);
        assert_eq!(
            (result.text.as_str(), result.report.len()),
            (input.as_str(), 0)
        );
    }
}

/// FU-38dR-1 HIGH: a span after folded whitespace maps back exactly once.
#[test]
fn folded_whitespace_keeps_exact_original_spans_and_full_coverage() {
    let contexts: Vec<(&str, String, String)> = vec![
        ("LF paragraph", s("x\n\n"), s(" trailing prose")),
        ("CRLF paragraph", s("x\r\n\r\n"), s(" trailing prose")),
        ("spaces and tabs", s("x \t \t "), s("\t trailing prose")),
        (
            "long spaces",
            ["x", " ".repeat(40).as_str()].concat(),
            s(
                " following prose  following prose  following prose  following prose  following prose ",
            ),
        ),
        (
            "long mixed whitespace",
            s("x \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n \t\n"),
            s(
                " following prose  following prose  following prose  following prose  following prose ",
            ),
        ),
    ];
    for (name, prefix, suffix) in contexts {
        for (kind, token) in WHITESPACE_TOKENS {
            let text = format!("{prefix}{token}{suffix}");
            let start = utf16_len(&prefix);
            let end = start + utf16_len(token);
            let (_, spans) = redact_with_spans(&text);
            assert_eq!(
                utf16_spans(&text, &spans),
                [(start, end, kind)],
                "{name}: {token}"
            );
        }
    }
}

#[test]
fn folded_whitespace_inside_and_between_tokens_maps_spans_exactly() {
    type Folded = (
        &'static str,
        &'static str,
        Vec<(RedactionKind, &'static str)>,
    );
    let cases: Vec<Folded> = vec![
        (
            "folded phone groups",
            "intro\n\n010 \t 1234   5678 trailing prose",
            vec![(Phone, "010 \t 1234   5678")],
        ),
        (
            "folded RRN groups after CRLF",
            "x\r\n\r\n900101 \t 1234567 trailing prose",
            vec![(Rrn, "900101 \t 1234567")],
        ),
        (
            "two numeric tokens with folded whitespace between",
            "x\n\n010-1234-5678 \t\n  900101-1234567 trailing prose",
            vec![(Phone, "010-1234-5678"), (Rrn, "900101-1234567")],
        ),
        (
            "email and phone after separate paragraphs",
            "x\n\na\n\njane.doe@example.com\n\n010-1234-5678 trailing prose",
            vec![(Email, "jane.doe@example.com"), (Phone, "010-1234-5678")],
        ),
        (
            "key and phone with long folded whitespace before both",
            "x                              sk-proj-abcdefgh12345678 \t\t 010-1234-5678 trailing prose",
            vec![
                (ApiKey, "sk-proj-abcdefgh12345678"),
                (Phone, "010-1234-5678"),
            ],
        ),
    ];
    for (name, text, tokens) in cases {
        let mut expected = Vec::new();
        let mut cursor = 0;
        for (kind, value) in tokens {
            let start = cursor + text[cursor..].find(value).unwrap();
            expected.push((
                utf16_len(&text[..start]),
                utf16_len(&text[..start]) + utf16_len(value),
                kind,
            ));
            cursor = start + value.len();
        }
        let (_, spans) = redact_with_spans(text);
        assert_eq!(utf16_spans(text, &spans), expected, "{name}");
    }
}

#[test]
fn the_input_cap_is_documented_and_enforced() {
    assert_eq!(MAX_REDACT_INPUT, 1024 * 1024);
    assert_eq!(
        check_redact_input_size(&"x".repeat(MAX_REDACT_INPUT)),
        Ok(())
    );
    let error = check_redact_input_size(&"x".repeat(MAX_REDACT_INPUT + 1)).unwrap_err();
    assert!(error.to_string().contains("MAX_REDACT_INPUT"));
    assert_eq!(error.length, MAX_REDACT_INPUT + 1);
    // UTF-16 units: an astral character counts twice, a Hangul syllable once.
    assert_eq!(
        check_redact_input_size(&"\u{1F600}".repeat(MAX_REDACT_INPUT / 2)),
        Ok(())
    );
    assert!(
        check_redact_input_size(&format!("{}x", "\u{1F600}".repeat(MAX_REDACT_INPUT / 2))).is_err()
    );
    assert_eq!(
        check_redact_input_size(&"가".repeat(MAX_REDACT_INPUT)),
        Ok(())
    );
}

/// The ADR-019 perf gate's adversarial shapes (opt-in by wall clock in the
/// reference), here by step counts.
#[test]
fn redaction_scales_linearly_on_the_adversarial_shapes() {
    let shapes: Vec<(&str, String)> = vec![
        ("overlapping super RRNs", s("⁸⁵¹²²⁷¹⁴⁸⁶⁹⁹⁷⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷")),
        ("uniform super run", s("⁵")),
        ("uniform sub run", s("₅")),
        ("alternating super/ASCII", s("⁰1⁰1²²³³⁴⁴⁵⁵⁶⁶⁷⁷⁸⁸⁹⁹")),
        (
            "long ZWSP chain in RRN",
            s("900101\u{200B}\u{200B}\u{200B}\u{200B}\u{200B}1234567 "),
        ),
        (
            "separator run over old cap",
            ["tel 010", " ".repeat(40).as_str(), "1234-5678 "].concat(),
        ),
        (
            "ideographic separator over old cap",
            ["010", "\u{3000}".repeat(40).as_str(), "1234\u{3000}5678 "].concat(),
        ),
        ("many +cc retries", s("+1 12 34 56 78999 ")),
        ("prefix-dense sk words", s("sk-abcdefgh ")),
        ("Bearer near-misses", s("Bearer abcdefghij ")),
        ("glued ASCII phone chain", s("01012345678 ")),
        ("glued mixed RRN+phone", s("900101123456701012345678 ")),
    ];
    for (label, unit) in shapes {
        assert_linear(label, |size| repeat_to_size(&unit, size));
    }
}

/// The reference compares 1 MiB of prose with paragraphs against FU-32's
/// time; without FU-32 here, the same prose must scan in linear steps.
#[test]
fn ascii_prose_with_paragraphs_scans_linearly() {
    let unit = format!(
        "{}\n\n",
        "The quick brown fox jumps over the lazy dog. ".repeat(40)
    );
    assert_linear("prose", |size| repeat_to_size(&unit, size));
    assert_eq!(redact(&repeat_to_size(&unit, 50_000)).report, []);
}
