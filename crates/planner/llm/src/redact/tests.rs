//! The reference's `privacy.test.ts`, case for case: its tables were read
//! from the reference file. Its timing gates count the scanner's steps
//! instead (deterministic, so the 4x-input ratio needs no noise margin); the
//! wall-clock bounds are an ignored test for an optimized build. The
//! untrusted-wrapper cases are in `fence`.

use super::test_corpus::{privacy_fuzz, repeat_to_size, utf16_spans};
use super::{
    MAX_REDACT_INPUT, RedactionCount, RedactionKind, RedactionReport, RedactionSpan, merge_spans,
    redact, redact_with_spans, scan_steps,
};
use RedactionKind::{ApiKey, Email, Phone, Rrn};

fn s(text: &str) -> String {
    text.to_owned()
}

fn counts(entries: &[(RedactionKind, usize)]) -> Vec<RedactionCount> {
    entries
        .iter()
        .map(|&(kind, count)| RedactionCount { kind, count })
        .collect()
}

/// `JSON.stringify(result.report)`.
fn report_json(report: &[RedactionCount]) -> String {
    let mut total = RedactionReport::new();
    total.add(report);
    total.to_json().to_string()
}

fn assert_unchanged(input: &str) {
    let result = redact(input);
    assert_eq!(result.text, input, "{input:?}");
    assert_eq!(result.report, [], "{input:?}");
}

#[test]
fn masks_emails() {
    let result = redact("Contact me at jane.doe+plan@example.co.kr before Friday.");
    assert_eq!(result.text, "Contact me at [REDACTED_EMAIL] before Friday.");
    assert_eq!(result.report, counts(&[(Email, 1)]));
}

#[test]
fn masks_korean_mobile_landline_and_e164_phone_numbers() {
    let result = redact("Call 010-1234-5678 or 02-987-6543 or +821012345678.");
    for value in ["010-1234-5678", "02-987-6543", "+821012345678"] {
        assert!(!result.text.contains(value));
    }
    assert_eq!(result.report, counts(&[(Phone, 3)]));
}

fn phone_formats() -> Vec<String> {
    vec![
        s("+82 10-1234-5678"),
        s("+82-10-1234-5678"),
        s("+82 (0)10-1234-5678"),
        s("010.1234.5678"),
        s("070-1234-5678"),
        s("0505-123-4567"),
        s("050-1234-5678"),
        s("(02) 123-4567"),
        s("(031) 123-4567"),
        s("+1 415 555 2671"),
        s("010–1234–5678"),
        s("010—1234—5678"),
        s("010‐1234‐5678"),
        s("010‑1234‑5678"),
        s("010-1234-5678"),
        s("01012345678"),
        s("010 1234 5678"),
        s("+821012345678"),
        s("02-123-4567"),
        s("031-123-4567"),
        s("080-1234-5678"),
        s("010 - 1234 - 5678"),
        s("010 -1234- 5678"),
        s("010/1234/5678"),
        s("010_1234_5678"),
        s("+1 (415) 555-2671"),
        s("(010) 1234-5678"),
        s("(070) 1234-5678"),
        s("０１０-１２３４-５６７８"),
        s("０１０１２３４５６７８"),
        s("010－1234－5678"),
        s("＋82 10-1234-5678"),
        s("010\u{200B}-1234-5678"),
        s("010−1234−5678"),
        s("010·1234·5678"),
        s("0082-10-1234-5678"),
        s("001-82-10-1234-5678"),
        s("82-10-1234-5678"),
        s("(+82) 10-1234-5678"),
        s("+82-(0)2-123-4567"),
    ]
}

#[test]
fn masks_every_phone_format_without_leaking_it() {
    for format in phone_formats() {
        let result = redact(&format!("x {format} y"));
        assert_eq!(result.text, "x [REDACTED_PHONE] y", "{format:?}");
        assert_eq!(result.report, counts(&[(Phone, 1)]), "{format:?}");
        assert!(!result.text.contains(&format));
        assert!(!report_json(&result.report).contains(&format));
    }
}

#[test]
fn masks_korean_resident_registration_numbers() {
    let result = redact("RRN 900101-1234567 on file.");
    assert_eq!(result.text, "RRN [REDACTED_RRN] on file.");
    assert_eq!(result.report, counts(&[(Rrn, 1)]));
}

fn rrn_formats() -> Vec<String> {
    vec![
        s("900101-1234567"),
        s("900101–1234567"),
        s("900101—1234567"),
        s("900101.1234567"),
        s("900101 - 1234567"),
        s("90010\u{200B}1–1234567"),
        s("９００１０１－１２３４５６７"),
        s("900101−1234567"),
    ]
}

#[test]
fn masks_every_rrn_format_without_leaking_it() {
    for format in rrn_formats() {
        let result = redact(&format!("x {format} y"));
        assert_eq!(result.text, "x [REDACTED_RRN] y", "{format:?}");
        assert_eq!(result.report, counts(&[(Rrn, 1)]), "{format:?}");
        assert!(!result.text.contains(&format));
        assert!(!report_json(&result.report).contains(&format));
    }
}

/// Mathematical and segmented digits are `Nd`, not footnote markers.
const DIGIT_STYLE_BASES: [(&str, u32); 6] = [
    ("math-bold", 0x1d7ce),
    ("double-struck", 0x1d7d8),
    ("sans", 0x1d7e2),
    ("sans-bold", 0x1d7ec),
    ("monospace", 0x1d7f6),
    ("segmented", 0x1fbf0),
];

const STYLED_DIGIT_FORMS: [(&str, &str, RedactionKind); 6] = [
    ("mobile phone", "010-1234-5678", Phone),
    ("glued mobile phone", "01012345678", Phone),
    ("landline phone", "02-123-4567", Phone),
    ("82-prefix phone", "82-10-1234-5678", Phone),
    ("RRN separated", "900101-1234567", Rrn),
    ("RRN glued", "9001011234567", Rrn),
];

fn style_digits(base: u32, core: &str) -> String {
    core.chars()
        .map(|c| {
            if c.is_ascii_digit() {
                char::from_u32(base + u32::from(c) - 0x30).unwrap()
            } else {
                c
            }
        })
        .collect()
}

#[test]
fn masks_styled_digits_without_leaking_them() {
    for (style, base) in DIGIT_STYLE_BASES {
        for (name, core, kind) in STYLED_DIGIT_FORMS {
            let format = style_digits(base, core);
            let result = redact(&format!("x {format} y"));
            assert_eq!(
                result.text,
                format!("x {} y", kind.mask()),
                "{style} {name}"
            );
            assert_eq!(result.report, counts(&[(kind, 1)]), "{style} {name}");
            assert!(!result.text.contains(&format));
        }
    }
}

#[test]
fn masks_literal_math_and_segmented_digit_tokens() {
    for format in [
        s("𝟎𝟏𝟎-𝟏𝟐𝟑𝟒-𝟓𝟔𝟕𝟖"),
        s("𝟗𝟎𝟎𝟏𝟎𝟏-𝟏𝟐𝟑𝟒𝟓𝟔𝟕"),
        s("𝟗𝟎𝟎𝟏𝟎𝟏𝟏𝟐𝟑𝟒𝟓𝟔𝟕"),
        s("𝟎𝟐-𝟏𝟐𝟑-𝟒𝟓𝟔𝟕"),
        s("𝟖𝟐-𝟏𝟎-𝟏𝟐𝟑𝟒-𝟓𝟔𝟕𝟖"),
        s("🯰🯱🯰-🯱🯲🯳🯴-🯵🯶🯷🯸"),
    ] {
        let result = redact(&format);
        assert_ne!(result.text, format);
        assert_eq!(result.report.len(), 1, "{format}");
        assert!(!result.text.contains(&format));
    }
}

/// FU-32: a number written entirely in super/subscript digits is masked.
#[test]
fn masks_numbers_written_entirely_in_super_or_subscript_digits() {
    let forms = [
        ("⁰¹⁰-¹²³⁴-⁵⁶⁷⁸", Phone),
        ("⁰¹⁰¹²³⁴⁵⁶⁷⁸", Phone),
        ("₀₁₀-₁₂₃₄-₅₆₇₈", Phone),
        ("₀₁₀₁₂₃₄₅₆₇₈", Phone),
        ("⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷", Rrn),
        ("₉₀₀₁₀₁-₁₂₃₄₅₆₇", Rrn),
    ];
    for (input, kind) in forms {
        let result = redact(input);
        assert_eq!(result.text, kind.mask(), "{input}");
        assert_eq!(result.report, counts(&[(kind, 1)]), "{input}");
        assert!(!result.text.contains(input));
    }
}

#[test]
fn masks_api_key_like_tokens() {
    for token in [
        "sk-proj-abcdefgh12345678",
        "tk_live_abcdefgh12345678",
        "ghp_abcdefghijklmnopqrstuvwx",
        "AKIAIOSFODNN7EXAMPLE",
        "xoxb-1234567890-abcdefghij",
        "AIzaSyA1234567890abcdefghijklmnopqrstuvw",
        "glpat-abcdefghij1234567890",
        "Bearer eyJhbGciOi.eyJzdWIiOi.SflKxwRJSM",
        "bearer eyJhbGciOi.eyJzdWIiOi.SflKxwRJSM",
    ] {
        let result = redact(&format!("token={token}"));
        assert_eq!(result.text, "token=[REDACTED_API_KEY]", "{token}");
        assert_eq!(result.report, counts(&[(ApiKey, 1)]), "{token}");
    }
}

#[test]
fn the_report_never_contains_the_original_values() {
    let secrets = [
        "jane@example.com",
        "010-1234-5678",
        "900101-1234567",
        "sk-proj-secret123",
    ];
    let result = redact(&format!("A {}", secrets.join(" B ")));
    let report = report_json(&result.report);
    for secret in secrets {
        assert!(!result.text.contains(secret));
        assert!(!report.contains(secret));
    }
    let kinds: Vec<RedactionKind> = result.report.iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, [Email, Phone, Rrn, ApiKey]);
}

#[test]
fn reports_counts_per_kind() {
    let result = redact("a@b.co c@d.co 010-1111-2222");
    assert_eq!(result.report, counts(&[(Email, 2), (Phone, 1)]));
}

#[test]
fn masks_whole_advanced_email_addresses() {
    for format in [
        s("jane＠example.com"),
        s("ja\u{200B}ne@example.com"),
        s("jane@exam\u{200B}ple.com"),
        s("홍길동@example.com"),
        s("jane@sub_domain.example.com"),
        s("x@a.b.c.d.e.kr"),
        ["a".repeat(80).as_str(), "@example.com"].concat(),
    ] {
        let result = redact(&format!("x {format} y"));
        assert_eq!(result.text, "x [REDACTED_EMAIL] y", "{format:?}");
        assert_eq!(result.report, counts(&[(Email, 1)]), "{format:?}");
        assert!(!result.text.contains(&format));
        assert!(!report_json(&result.report).contains(&format));
    }
}

#[test]
fn falls_back_to_a_shorter_cc_group_count_when_the_trailing_check_rejects() {
    let cases = [
        ("+82 10 1234 5678 12345", "[REDACTED_PHONE] 12345"),
        ("+1 415 555 2671 12345", "[REDACTED_PHONE] 12345"),
        ("+82-10-1234-5678 / 12345", "[REDACTED_PHONE] / 12345"),
        ("+44 20 7946 0958 123456", "[REDACTED_PHONE] 123456"),
    ];
    for (input, output) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input}");
        assert_eq!(result.report, counts(&[(Phone, 1)]), "{input}");
    }
}

#[test]
fn evaluates_word_boundaries_against_original_characters() {
    let cases = [
        (
            "+82 10-1234-5678\u{200B}+82 10-9876-5432",
            "[REDACTED_PHONE]\u{200B}[REDACTED_PHONE]",
            Phone,
            2,
        ),
        (
            "AKIAABCDEFGHIJKLMNOP\u{200B}AKIAABCDEFGHIJKLMNOQ",
            "[REDACTED_API_KEY]\u{200B}[REDACTED_API_KEY]",
            ApiKey,
            2,
        ),
        ("①+82 10-1234-5678", "①[REDACTED_PHONE]", Phone, 1),
        ("²+82 10-1234-5678", "²[REDACTED_PHONE]", Phone, 1),
        (
            "1\u{200B}+82 10-1234-5678",
            "1\u{200B}[REDACTED_PHONE]",
            Phone,
            1,
        ),
        ("①0082-10-1234-5678", "①[REDACTED_PHONE]", Phone, 1),
        ("①sk-abcdefgh12345678", "①[REDACTED_API_KEY]", ApiKey, 1),
    ];
    for (input, output, kind, count) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input:?}");
        assert_eq!(result.report, counts(&[(kind, count)]), "{input:?}");
    }
}

/// FU-38cR2 LOW: the run extension fires only at the pattern's `L_max`.
#[test]
fn short_key_like_words_with_an_underscore_tail_stay_unmasked() {
    for input in [
        ["ghp_", "a".repeat(30).as_str(), "_tail"].concat(),
        ["xoxb-", "a".repeat(20).as_str(), "_x"].concat(),
    ] {
        assert_unchanged(&input);
    }
}

#[test]
fn adjacency_negatives_stay_unmasked() {
    for input in [
        s("1010-1234-5678"),
        s("010-1234-56789"),
        s("1900101-1234567"),
        s("900101-12345678"),
        s("９010-1234-5678"),
        s("010-1234-5678９"),
        s("x+82 10-1234-5678"),
        s("1+82 10-1234-5678"),
        s("abcAKIAABCDEFGHIJKLMNOP"),
        s("AKIAABCDEFGHIJKLMNOQabc"),
    ] {
        assert_unchanged(&input);
    }
}

#[test]
fn evaluates_digit_boundaries_against_original_characters() {
    let cases = [
        ("900101-1234567³", "[REDACTED_RRN]³", Rrn, 1),
        (
            "주민번호:900101-1234567¹",
            "주민번호:[REDACTED_RRN]¹",
            Rrn,
            1,
        ),
        ("②900101-1234567", "②[REDACTED_RRN]", Rrn, 1),
        ("010-1234-5678²", "[REDACTED_PHONE]²", Phone, 1),
        ("010-1234-5678⁰", "[REDACTED_PHONE]⁰", Phone, 1),
        ("①010-1234-5678", "①[REDACTED_PHONE]", Phone, 1),
        ("㉑010-1234-5678", "㉑[REDACTED_PHONE]", Phone, 1),
        ("010-1234-5678㉑", "[REDACTED_PHONE]㉑", Phone, 1),
        ("02-123-4567²", "[REDACTED_PHONE]²", Phone, 1),
        (
            "010-1234-5678\u{200B}010-9876-5432",
            "[REDACTED_PHONE]\u{200B}[REDACTED_PHONE]",
            Phone,
            2,
        ),
        (
            "1\u{200B}010-1234-5678",
            "1\u{200B}[REDACTED_PHONE]",
            Phone,
            1,
        ),
        ("900101-1234567\u{200B}2", "[REDACTED_RRN]\u{200B}2", Rrn, 1),
        (
            "Room 3010 010-1234-5678",
            "Room 3010 [REDACTED_PHONE]",
            Phone,
            1,
        ),
        (
            "No.1010 010-1234-5678",
            "No.1010 [REDACTED_PHONE]",
            Phone,
            1,
        ),
        (
            "사번 2019010 010-1234-5678",
            "사번 2019010 [REDACTED_PHONE]",
            Phone,
            1,
        ),
        ("1031 031-1234-5678", "1031 [REDACTED_PHONE]", Phone, 1),
        ("①9001011234567", "①[REDACTED_RRN]", Rrn, 1),
        ("⁰9001011234567", "⁰[REDACTED_RRN]", Rrn, 1),
        ("㉑9001011234567", "㉑[REDACTED_RRN]", Rrn, 1),
        ("²𝟥𝟤𝟫𝟪𝟩𝟪𝟩𝟩𝟤𝟣\u{3164}𝟨𝟪𝟢»", "²[REDACTED_RRN]»", Rrn, 1),
        ("①𝟎𝟏𝟎-𝟏𝟐𝟑𝟒-𝟓𝟔𝟕𝟖", "①[REDACTED_PHONE]", Phone, 1),
    ];
    for (input, output, kind, count) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input:?}");
        assert_eq!(result.report, counts(&[(kind, count)]), "{input:?}");
        assert!(!result.text.contains(input));
    }
}

#[test]
fn strips_default_ignorable_code_points_between_digits() {
    for ignorable in [
        s("\u{200E}"),
        s("\u{200F}"),
        s("\u{202C}"),
        s("\u{2061}"),
        s("\u{2062}"),
        s("\u{2063}"),
        s("\u{2064}"),
        s("\u{2066}"),
        s("\u{2069}"),
        s("\u{034F}"),
        s("\u{FE0F}"),
        s("\u{180E}"),
        s("\u{E0020}"),
    ] {
        let result = redact(&format!("010{ignorable}-1234-5678"));
        assert_eq!(result.text, "[REDACTED_PHONE]", "{ignorable:?}");
        assert_eq!(result.report, counts(&[(Phone, 1)]));
    }
}

#[test]
fn known_limitations_remain_unmasked() {
    let cases: Vec<(&str, String)> = vec![
        ("[at]/[dot] obfuscation", s("jane [at] example [dot] com")),
        ("Hangul digits", s("일공일-일이삼사-오육칠팔")),
        ("business number", s("1588-1234")),
        ("unbalanced international paren", s("+82)10-1234-5678")),
        ("spaced at-sign email", s("jane @ example.com")),
        ("ideographic full stop domain", s("jane@example。com")),
        ("IDN domain", s("jane@exämple.com")),
        ("quoted local part", s("\"jane.doe\"@example.com")),
        ("opaque bearer token", s("bearer opaque-token-value")),
        (
            "bare JWT",
            s("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefgh"),
        ),
        (
            "AIza with more than 40 trailing characters",
            ["AIza", "A".repeat(50).as_str()].concat(),
        ),
        ("tilde separator", s("010~1234~5678")),
        ("combining accent inside digits", s("010\u{0301}-1234-5678")),
        (
            "email local part after more than 320 non-delimiter characters",
            ["x".repeat(400).as_str(), "@example.com"].concat(),
        ),
        (
            "email inside a long URL query string",
            [
                "https://t.example.com/r?u=",
                "x".repeat(380).as_str(),
                "&to=jane@example.com",
            ]
            .concat(),
        ),
        (
            "domain label longer than 63 characters",
            ["jane@", "a".repeat(64).as_str(), ".com"].concat(),
        ),
    ];
    for (name, text) in cases {
        let result = redact(&text);
        assert_eq!(
            (result.text.as_str(), result.report.len()),
            (text.as_str(), 0),
            "{name}"
        );
    }
}

/// ADR-019 (10)-(11): out-of-scope shapes keep their exact current output.
#[test]
fn known_limitations_keep_their_exact_current_output() {
    let cases: Vec<(&str, String, String)> = vec![
        (
            "glued same-kind RRN window",
            s("900101-1234567900101-1234567"),
            s("900101-[REDACTED_RRN]-1234567"),
        ),
        (
            "glued same-kind RRN windows (dust)",
            s("900101-1234567870304-2345678"),
            s("900101-[REDACTED_RRN]-2345678"),
        ),
        (
            "glued 010 phone pair",
            s("0101234567801012345678"),
            s("0101234567801012345678"),
        ),
        (
            "glued 02 phone pair",
            s("02012345670201234567"),
            s("02012345670201234567"),
        ),
        (
            "glued 070 phone pair",
            s("0701234567807012345678"),
            s("0701234567807012345678"),
        ),
        (
            "3+ glued ASCII cross-kind chain",
            s("9001011234567010123456789001011234567"),
            s("9001011234567010123456789001011234567"),
        ),
        (
            "3+ glued ASCII cross-kind chain (dashed R+P+R)",
            s("900101-1234567010-1234-5678900101-1234567"),
            s("900101-1234567010-1234-5678900101-1234567"),
        ),
        (
            "glued ghp_ key pair (FU-32 parity)",
            [
                "ghp_",
                "a".repeat(93).as_str(),
                "ghp_",
                "a".repeat(93).as_str(),
            ]
            .concat(),
            [
                "ghp_",
                "a".repeat(93).as_str(),
                "ghp_",
                "a".repeat(93).as_str(),
            ]
            .concat(),
        ),
        (
            "33 dashes exceed the non-whitespace separator cap",
            ["010", "-".repeat(33).as_str(), "1234-5678"].concat(),
            ["010", "-".repeat(33).as_str(), "1234-5678"].concat(),
        ),
        (
            "spaced-dash run exceeds the non-whitespace separator cap",
            s("900101 - - - - - - - - - - - - - - - - -1234567"),
            s("900101 - - - - - - - - - - - - - - - - -1234567"),
        ),
        (
            "40 dots exceed the non-whitespace separator cap",
            ["010", ".".repeat(40).as_str(), "1234.5678"].concat(),
            ["010", ".".repeat(40).as_str(), "1234.5678"].concat(),
        ),
    ];
    for (name, input, output) in cases {
        assert_eq!(redact(&input).text, output, "{name}");
    }
}

/// FU-38c item 6: a super/subscript + `Nd` token is masked completely.
#[test]
fn masks_mixed_super_or_subscript_and_nd_tokens_completely() {
    let cases = [
        ("¹²³⁴⁵⁶-1234567", Rrn, ""),
        ("⁰¹⁰-1234-5678", Phone, ""),
        ("¹⁹00101¹²³⁴⁵⁶𝟕", Rrn, ""),
        ("⁰¹⁰-¹²³⁴-⁵⁶⁷𝟖", Phone, ""),
        ("⁰¹⁰-¹²³⁴-⁵⁶⁷⁸²", Phone, "²"),
        ("⁹⁰⁰¹⁰¹-¹²³⁴⁵⁶⁷²", Rrn, "²"),
    ];
    for (input, kind, suffix) in cases {
        let result = redact(&format!("x {input} y"));
        assert_eq!(
            result.text,
            format!("x {}{suffix} y", kind.mask()),
            "{input}"
        );
        assert_eq!(result.report, counts(&[(kind, 1)]), "{input}");
        assert!(!result.text.contains(input));
    }
}

#[test]
fn treats_fullwidth_ascii_variants_as_word_characters() {
    let cases: Vec<(String, &str)> = vec![
        (s("ＡKIAABCDEFGHIJKLMNOP"), "[REDACTED_API_KEY]"),
        (s(" ＡKIAABCDEFGHIJKLMNOP"), " [REDACTED_API_KEY]"),
        (
            s("ｓｋ－ａｂｃｄｅｆｇｈ１２３４５６７８"),
            "[REDACTED_API_KEY]",
        ),
        (s("key: ｓk-abcdefgh12345678"), "key: [REDACTED_API_KEY]"),
        (
            ["ｇhp_", "a".repeat(24).as_str()].concat(),
            "[REDACTED_API_KEY]",
        ),
        (
            s("Ｂearer abcdefgh.abcdefgh.abcdefgh"),
            "[REDACTED_API_KEY]",
        ),
        (s("ｘoxb-1234567890ab"), "[REDACTED_API_KEY]"),
        (
            ["ＡＩza", "A".repeat(35).as_str()].concat(),
            "[REDACTED_API_KEY]",
        ),
        (s("sk-abcdefgh１２３４５６７８"), "[REDACTED_API_KEY]"),
        (s("AKIAABCDEFGHIJKLMNO５"), "[REDACTED_API_KEY]"),
    ];
    for (input, output) in cases {
        let result = redact(&input);
        assert_eq!(result.text, output, "{input}");
        assert_eq!(result.report, counts(&[(ApiKey, 1)]), "{input}");
    }
}

#[test]
fn aiza_retries_a_shorter_bounded_length() {
    let cases: Vec<(String, &str, usize)> = vec![
        (
            [
                "AIza",
                "A".repeat(35).as_str(),
                "-AIza",
                "A".repeat(35).as_str(),
            ]
            .concat(),
            "[REDACTED_API_KEY]-[REDACTED_API_KEY]",
            2,
        ),
        (
            ["AIza", "A".repeat(35).as_str(), "-suffixlong"].concat(),
            "[REDACTED_API_KEY]-suffixlong",
            1,
        ),
    ];
    for (input, output, count) in cases {
        let result = redact(&input);
        assert_eq!(result.text, output, "{input}");
        assert_eq!(result.report, counts(&[(ApiKey, count)]), "{input}");
    }
}

#[test]
fn checks_cc_fallback_ends_with_the_original_character_boundary() {
    let cases = [
        ("+44 7402 3580 7649 611⑳", "[REDACTED_PHONE]⑳"),
        ("+1 23 372 187 567⑳", "[REDACTED_PHONE]⑳"),
        (
            "+82 10 1234 5678\u{200B}12345",
            "[REDACTED_PHONE]\u{200B}12345",
        ),
        ("＋\u{200C}82 8916 3731 8561,", "[REDACTED_PHONE],"),
        (
            "+\u{180E}82 8288 2502 1185 9312 876233",
            "[REDACTED_PHONE] 876233",
        ),
    ];
    for (input, output) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input:?}");
        assert_eq!(result.report, counts(&[(Phone, 1)]), "{input:?}");
    }
}

#[test]
fn masks_a_separator_less_rrn_without_leaking_its_tail() {
    let cases = [
        (
            "⁰176７2\u{200E}4５\u{200F}19899\u{2069}6|",
            "⁰[REDACTED_RRN]|",
        ),
        ("⁰1767245198996|", "⁰[REDACTED_RRN]|"),
        ("¹1767245198996|", "¹[REDACTED_RRN]|"),
        ("²1767245198996|", "²[REDACTED_RRN]|"),
        ("³1767245198996|", "³[REDACTED_RRN]|"),
        ("①1767245198996|", "①[REDACTED_RRN]|"),
        ("⑳1767245198996|", "⑳[REDACTED_RRN]|"),
        ("㉑1767245198996|", "㉑[REDACTED_RRN]|"),
        ("9001011234567|", "[REDACTED_RRN]|"),
    ];
    for (input, output) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input:?}");
        assert_eq!(result.report, counts(&[(Rrn, 1)]), "{input:?}");
    }
}

#[test]
fn word_boundaries_at_input_edges_only_mask_the_token_itself() {
    let cases = [
        ("sk-abcdefgh12345678-", "[REDACTED_API_KEY]-"),
        ("AKIAABCDEFGHIJKLMNOP-", "[REDACTED_API_KEY]-"),
        ("-sk-abcdefgh12345678", "-[REDACTED_API_KEY]"),
    ];
    for (input, output) in cases {
        let result = redact(input);
        assert_eq!(result.text, output, "{input}");
        assert_eq!(result.report, counts(&[(ApiKey, 1)]), "{input}");
    }
}

#[test]
fn text_without_secrets_is_returned_unchanged_with_an_empty_report() {
    assert_unchanged("No personal data here, just a plan.");
    assert_unchanged("");
    assert_unchanged("한국어만 있는 문장입니다.");
}

#[test]
fn merges_overlapping_spans_into_their_union() {
    let span = |start, end, kind| RedactionSpan { start, end, kind };
    assert_eq!(
        merge_spans(&[span(0, 10, Email), span(6, 14, Email)]),
        [span(0, 14, Email)]
    );
    assert_eq!(
        merge_spans(&[span(0, 5, Phone), span(5, 9, Rrn)]),
        [span(0, 5, Phone), span(5, 9, Rrn)]
    );
    // Unsorted input, and the first span's kind is kept.
    assert_eq!(
        merge_spans(&[span(4, 9, Rrn), span(0, 5, Phone)]),
        [span(0, 9, Phone)]
    );
}

#[test]
fn known_limitation_a_partial_mask_remains_after_nine_domain_labels() {
    let result = redact("x@a.b.c.d.e.f.g.h.i.j.kr");
    assert_eq!(result.report, counts(&[(Email, 1)]));
    assert_eq!(result.text, "[REDACTED_EMAIL].j.kr");
}

#[test]
fn spans_are_byte_offsets_of_the_input() {
    let input = "연락처 010-1234-5678, 메일 jane@example.com";
    let (result, spans) = redact_with_spans(input);
    assert_eq!(&input[spans[0].start..spans[0].end], "010-1234-5678");
    assert_eq!(&input[spans[1].start..spans[1].end], "jane@example.com");
    assert_eq!(
        result.text,
        "연락처 [REDACTED_PHONE], 메일 [REDACTED_EMAIL]"
    );
    assert_eq!(
        utf16_spans(input, &spans),
        [(4, 17, Phone), (22, 38, Email)]
    );
}

// --- Linearity (the reference's ratio gates, on step counts).

/// time(4S) / time(S) in the reference; steps here.
const LINEARITY_RATIO_LIMIT: f64 = 5.0;
const LINEARITY_SMALL_SIZE: usize = 25_000;

#[allow(clippy::cast_precision_loss)]
fn linearity_ratio(
    steps: impl Fn(&str) -> u64,
    build: impl Fn(usize) -> String,
) -> (u64, u64, f64) {
    let small = steps(&build(LINEARITY_SMALL_SIZE));
    let large = steps(&build(LINEARITY_SMALL_SIZE * 4));
    (small, large, large as f64 / small.max(1) as f64)
}

pub(super) fn assert_linear(label: &str, build: impl Fn(usize) -> String) {
    let (small, large, ratio) = linearity_ratio(scan_steps, build);
    assert!(
        ratio <= LINEARITY_RATIO_LIMIT,
        "{label} is super-linear: steps(4S)/steps(S) = {large}/{small} = {ratio:.2} > {LINEARITY_RATIO_LIMIT}"
    );
}

#[test]
fn the_linearity_gate_rejects_a_deliberately_quadratic_mutant() {
    let quadratic = |text: &str| {
        let length = (text.len() / 64).max(1) as u64;
        length * length
    };
    let (_, _, ratio) = linearity_ratio(quadratic, |size| "x".repeat(size));
    assert!(ratio > LINEARITY_RATIO_LIMIT, "{ratio}");
    let (_, _, linear) = linearity_ratio(scan_steps, |size| "x".repeat(size));
    assert!(linear <= LINEARITY_RATIO_LIMIT, "{linear}");
}

/// `pathologicalEmailInputs`: 100 KB of each shape, scanned linearly.
const PATHOLOGICAL_UNITS: [(&str, &str); 4] = [
    ("dotted local part", "a."),
    ("dashed labels", "foo-bar-baz-"),
    ("numeric dots", "1.2.3."),
    ("at signs", "a@"),
];

#[test]
fn redaction_stays_linear_on_pathological_email_inputs() {
    for (label, unit) in PATHOLOGICAL_UNITS {
        let text = repeat_to_size(unit, 100_000);
        assert!(text.len() >= 100_000);
        assert!(!redact(&text).text.contains("@example.com"));
        assert_linear(label, |size| repeat_to_size(unit, size));
    }
}

#[test]
fn redaction_of_many_matches_scales_linearly() {
    type ManyMatches = (
        &'static str,
        &'static str,
        usize,
        Option<(RedactionKind, usize)>,
    );
    let cases: [ManyMatches; 4] = [
        (
            "15K emails in 105KB",
            "a@b.cd ",
            15_000,
            Some((Email, 15_000)),
        ),
        (
            "10K phones in 110KB",
            "0101234567 ",
            10_000,
            Some((Phone, 10_000)),
        ),
        ("100KB astral emoji", "\u{1F600}", 50_000, None),
        (
            "200KB contact CSV",
            "Kim,010-1234-5678,kim@example.com\n",
            6_000,
            Some((Phone, 6_000)),
        ),
    ];
    for (label, unit, repeats, expected) in cases {
        let result = redact(&unit.repeat(repeats));
        if let Some((kind, count)) = expected {
            assert!(
                result.report.contains(&RedactionCount { kind, count }),
                "{label}"
            );
        }
        assert_linear(label, |size| repeat_to_size(unit, size));
    }
}

#[test]
fn redaction_stays_linear_on_adversarial_inputs() {
    let cases: Vec<(&str, String)> = vec![
        ("+20 digits", ["+", "1".repeat(20).as_str(), " "].concat()),
        (
            "+1 20 digits newline",
            ["+1 ", "2".repeat(20).as_str(), "\n"].concat(),
        ),
        ("xsk_", s("xsk_")),
        ("axoxb-", s("axoxb-")),
        ("aglpat-", s("aglpat-")),
        ("xgithub_pat_", s("xgithub_pat_")),
    ];
    for (label, unit) in cases {
        assert_linear(label, |size| repeat_to_size(&unit, size));
    }
}

#[test]
fn a_rejected_cc_final_group_scans_separators_linearly() {
    let separator_run = |run: String| format!("+1 12 34{run}567899999");
    type Build = Box<dyn Fn(usize) -> String>;
    let cases: [(&str, Build); 8] = [
        (
            "space + rejected final group",
            Box::new(move |size| separator_run(" ".repeat(size))),
        ),
        (
            "space + 2-group head",
            Box::new(|size| format!("+1 12 34 56{}78999", " ".repeat(size))),
        ),
        (
            "tab run",
            Box::new(move |size| separator_run("\t".repeat(size))),
        ),
        (
            "newline run",
            Box::new(|size| format!("+1 12 34 56{}78999", "\n".repeat(size))),
        ),
        (
            "-._/ run",
            Box::new(move |size| separator_run("-._/".repeat(size.div_ceil(4)))),
        ),
        (
            "ideographic space run",
            Box::new(move |size| separator_run("\u{3000}".repeat(size))),
        ),
        (
            "em space run",
            Box::new(move |size| separator_run("\u{2003}".repeat(size))),
        ),
        (
            "fullwidth digits and ideographic space",
            Box::new(|size| {
                format!(
                    "＋１ １２ ３４{}５６７８９９９９９",
                    "\u{3000}".repeat(size)
                )
            }),
        ),
    ];
    for (label, build) in cases {
        assert_linear(label, build);
    }
}

/// The reference's absolute ceilings (`PRIVACY_PERF_ASSERT=1`): 100 KB of the
/// pathological and many-match shapes each under 200 ms, best of five. A
/// wall clock depends on the machine's load, so it runs on request:
/// `cargo test -p ohmydate-llm --lib -- --ignored wall_clock` (it passed in a
/// debug build when L3 landed).
#[test]
#[ignore = "wall-clock bound, run on request"]
fn wall_clock_bounds_of_the_reference() {
    let mut shapes: Vec<String> = PATHOLOGICAL_UNITS
        .iter()
        .map(|(_, unit)| repeat_to_size(unit, 100_000))
        .collect();
    shapes.push("a@b.cd ".repeat(15_000));
    shapes.push("0101234567 ".repeat(10_000));
    for text in shapes {
        let best = (0..5)
            .map(|_| {
                let started = std::time::Instant::now();
                let _ = redact(&text);
                started.elapsed()
            })
            .min()
            .unwrap();
        assert!(best.as_millis() < 200, "{best:?} for {}", &text[..20]);
    }
}

// --- The seeded fuzz.

/// M2-01cR-1: 17 seeds x 1,177 cases; every generated token is masked whole.
#[test]
fn the_seeded_fuzz_covers_every_core_character() {
    let cases = privacy_fuzz();
    assert_eq!(cases.len(), 17 * 1_177);
    let mut failures = Vec::new();
    for case in &cases {
        let (result, spans) = redact_with_spans(&case.text);
        let spans = utf16_spans(&case.text, &spans);
        let leaked = case.core.iter().any(|&(start, end)| {
            !spans
                .iter()
                .any(|&(span_start, span_end, _)| span_start <= start && span_end >= end)
        });
        if (leaked || result.report.is_empty()) && failures.len() < 10 {
            failures.push(format!("{:?} {:?} -> {spans:?}", case.kind, case.text));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_input_cap_counts_utf16_units() {
    assert_eq!(MAX_REDACT_INPUT, 1024 * 1024);
}
