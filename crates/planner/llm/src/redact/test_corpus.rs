//! Shared by the redaction tests: the reference tests' seeded generators,
//! ported line by line (the pack's input digests show they make the same
//! texts), UTF-16 coordinates and coverage, and the pack's digest lines.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use super::{RedactionKind, RedactionSpan};

/// The reference tests' PRNG (`mulberry32`).
#[derive(Debug, Clone)]
pub(crate) struct Mulberry32(u32);

impl Mulberry32 {
    pub(crate) const fn new(seed: u32) -> Self {
        Self(seed)
    }

    pub(crate) fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let state = self.0;
        let mut value = (state ^ (state >> 15)).wrapping_mul(1 | state);
        value = value.wrapping_add((value ^ (value >> 7)).wrapping_mul(61 | value)) ^ value;
        f64::from(value ^ (value >> 14)) / 4_294_967_296.0
    }
}

/// `Math.floor(random() * length)`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(crate) fn index(random: &mut dyn FnMut() -> f64, length: usize) -> usize {
    (random() * length as f64).floor() as usize
}

pub(crate) fn pick<'a, T>(random: &mut dyn FnMut() -> f64, values: &'a [T]) -> &'a T {
    &values[index(random, values.len())]
}

/// `min + Math.floor(random() * (max - min + 1))`.
pub(crate) fn int(random: &mut dyn FnMut() -> f64, min: usize, max: usize) -> usize {
    min + index(random, max - min + 1)
}

/// A string that also counts its UTF-16 length (the reference's `length`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Text {
    pub(crate) text: String,
    pub(crate) len: usize,
}

impl Text {
    pub(crate) fn push(&mut self, part: &str) {
        self.text.push_str(part);
        self.len += utf16_len(part);
    }
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The UTF-16 offset of each byte offset that starts a character (and of the
/// end).
fn utf16_offsets(text: &str) -> Vec<(usize, usize)> {
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        offsets.push((byte, units));
        units += c.len_utf16();
    }
    offsets.push((text.len(), units));
    offsets
}

/// Spans in UTF-16 units, as the reference reports them.
pub(crate) fn utf16_spans(
    text: &str,
    spans: &[RedactionSpan],
) -> Vec<(usize, usize, RedactionKind)> {
    let offsets = utf16_offsets(text);
    let unit = |byte: usize| {
        let at = offsets
            .binary_search_by_key(&byte, |&(b, _)| b)
            .unwrap_or_else(|_| panic!("span edge {byte} splits a character"));
        offsets[at].1
    };
    spans
        .iter()
        .map(|span| (unit(span.start), unit(span.end), span.kind))
        .collect()
}

/// The UTF-16 units of `text`.
pub(crate) fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Which UTF-16 units the spans cover.
pub(crate) fn coverage(text: &str, spans: &[RedactionSpan]) -> Vec<bool> {
    let mut covered = vec![false; utf16_len(text)];
    for (start, end, _) in utf16_spans(text, spans) {
        covered[start..end].fill(true);
    }
    covered
}

/// Coverage from the pack's `"s-e,s-e"` form.
pub(crate) fn coverage_of_ranges(length: usize, ranges: &str) -> Vec<bool> {
    let mut covered = vec![false; length];
    for range in ranges.split(',').filter(|range| !range.is_empty()) {
        let (start, end) = range.split_once('-').unwrap();
        covered[start.parse::<usize>().unwrap()..end.parse::<usize>().unwrap()].fill(true);
    }
    covered
}

/// One line of a pack digest: the text, NUL, its spans (UTF-16).
pub(crate) fn digest_line(out: &mut String, text: &str, spans: &[RedactionSpan]) {
    out.push_str(text);
    out.push('\0');
    for (index, (start, end, kind)) in utf16_spans(text, spans).into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(out, "{start}:{end}:{}", kind.as_str());
    }
    out.push('\n');
}

pub(crate) fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// `/[0-9０-９⁰¹²³⁴⁵⁶⁷⁸⁹₀₁₂₃₄₅₆₇₈₉]/` on one UTF-16 unit.
pub(crate) fn required_digit(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(|c| {
        c.is_ascii_digit()
            || ('\u{FF10}'..='\u{FF19}').contains(&c)
            || "⁰¹²³⁴⁵⁶⁷⁸⁹₀₁₂₃₄₅₆₇₈₉".contains(c)
    })
}

/// The required digits the spans leave uncovered (`uncoveredText`).
pub(crate) fn uncovered(text: &str, spans: &[RedactionSpan]) -> Vec<String> {
    let covered = coverage(text, spans);
    units(text)
        .into_iter()
        .enumerate()
        .filter(|&(index, unit)| required_digit(unit) && !covered[index])
        .map(|(index, unit)| format!("{index}:{}", char::from_u32(u32::from(unit)).unwrap_or('?')))
        .collect()
}

// ---------------------------------------------------------------------------
// privacy.test.ts: "seeded 20,009-case fuzz covers every core character".

pub(crate) const SEEDS: u32 = 17;
pub(crate) const CASES_PER_SEED: usize = 1_177;

const FUZZ_IGNORABLES: [&str; 20] = [
    "\u{00AD}", "\u{034F}", "\u{061C}", "\u{115F}", "\u{1160}", "\u{17B4}", "\u{17B5}", "\u{180B}",
    "\u{180C}", "\u{180D}", "\u{180E}", "\u{200B}", "\u{200C}", "\u{200D}", "\u{200E}", "\u{200F}",
    "\u{202A}", "\u{202E}", "\u{2060}", "\u{FE0F}",
];

const LEFT_NEIGHBOURS: [&str; 17] = [
    "",
    " ",
    "Room 3010 ",
    "No.1010 ",
    "사번 2019010 ",
    "\u{1F600}",
    "㈜",
    "\u{FDFA}",
    "中",
    "①",
    "⑳",
    "㉑",
    "⁰",
    "¹",
    "²",
    "³",
    "\u{0301}",
];

const RIGHT_NEIGHBOURS: [&str; 13] = [
    "",
    " ",
    "\u{1F600}",
    "㈜",
    "\u{FDFA}",
    "中",
    "①",
    "⑳",
    "⁰",
    "¹",
    "²",
    "³",
    "\u{0301}",
];

const FUZZ_DIGIT_STYLE_BASES: [u32; 6] = [0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1fbf0];

/// One fuzz case: its kind, text and the UTF-16 range of each core
/// character.
#[derive(Debug, Clone)]
pub(crate) struct Generated {
    pub(crate) kind: RedactionKind,
    pub(crate) text: String,
    pub(crate) core: Vec<(usize, usize)>,
}

fn fuzz_digits(random: &mut dyn FnMut() -> f64, count: usize) -> String {
    (0..count).map(|_| int(random, 0, 9).to_string()).collect()
}

fn fuzz_letters(random: &mut dyn FnMut() -> f64, count: usize, alphabet: &str) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    (0..count).map(|_| *pick(random, &chars)).collect()
}

fn make_phone(random: &mut dyn FnMut() -> f64) -> String {
    match int(random, 0, 2) {
        0 => {
            let third = pick(random, &["0", "1", "6", "7", "8", "9"]).to_owned();
            let a = fuzz_digits(random, 4);
            let b = fuzz_digits(random, 4);
            format!("01{third}-{a}-{b}")
        }
        1 => {
            let area = pick(random, &["2", "31", "32", "41", "51", "55"]).to_owned();
            let middle = 3 + int(random, 0, 1);
            let a = fuzz_digits(random, middle);
            let b = fuzz_digits(random, 4);
            format!("0{area}-{a}-{b}")
        }
        _ => {
            let count = int(random, 2, 4);
            let groups: Vec<String> = (0..count)
                .map(|_| {
                    let length = int(random, 2, 4);
                    fuzz_digits(random, length)
                })
                .collect();
            let country = pick(random, &["82", "1", "44", "61"]).to_owned();
            format!("+{country} {}", groups.join(" "))
        }
    }
}

fn make_rrn(random: &mut dyn FnMut() -> f64) -> String {
    let front = fuzz_digits(random, 6);
    let gender = pick(random, &["1", "2", "3", "4", "5", "6", "7", "8"]).to_owned();
    let back = fuzz_digits(random, 6);
    if random() < 0.5 {
        format!("{front}{gender}{back}")
    } else {
        format!("{front}-{gender}{back}")
    }
}

fn make_email(random: &mut dyn FnMut() -> f64) -> String {
    let local_length = int(random, 8, 16);
    let local = fuzz_letters(random, local_length, "abcdefghijklmnopqrstuvwxyz0123456789");
    let domain_length = int(random, 4, 8);
    let domain = fuzz_letters(random, domain_length, "abcdefghijklmnopqrstuvwxyz");
    let tld = pick(random, &["com", "co.kr", "net"]).to_owned();
    format!("{local}@{domain}.{tld}")
}

fn make_api_key(random: &mut dyn FnMut() -> f64) -> String {
    if random() < 0.5 {
        let body = fuzz_letters(random, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        return format!("AKIA{body}");
    }
    let length = int(random, 12, 20);
    let body = fuzz_letters(random, length, "abcdefghijklmnopqrstuvwxyz0123456789");
    format!("sk-{body}")
}

fn compatibility_char(c: char, random: &mut dyn FnMut() -> f64, rate: f64) -> char {
    if random() >= rate {
        return c;
    }
    let code = u32::from(c);
    let folded = match c {
        '@' => 0xFF20,
        '+' => 0xFF0B,
        '-' => 0xFF0D,
        '0'..='9' => 0xFF10 + code - 0x30,
        'A'..='Z' => 0xFF21 + code - 0x41,
        'a'..='z' => 0xFF41 + code - 0x61,
        _ => return c,
    };
    char::from_u32(folded).unwrap_or(c)
}

fn fuzz_styled_digit(c: char, random: &mut dyn FnMut() -> f64) -> char {
    if !c.is_ascii_digit() {
        return c;
    }
    char::from_u32(*pick(random, &FUZZ_DIGIT_STYLE_BASES) + u32::from(c) - 0x30).unwrap_or(c)
}

fn generate(random: &mut dyn FnMut() -> f64) -> Generated {
    let kind = *pick(
        random,
        &[
            RedactionKind::Phone,
            RedactionKind::Rrn,
            RedactionKind::Email,
            RedactionKind::ApiKey,
        ],
    );
    let core = match kind {
        RedactionKind::Phone => make_phone(random),
        RedactionKind::Rrn => make_rrn(random),
        RedactionKind::Email => make_email(random),
        RedactionKind::ApiKey => make_api_key(random),
    };
    let styled = matches!(kind, RedactionKind::Phone | RedactionKind::Rrn) && random() < 0.5;
    let rate = if random() < 0.7 { 0.35 } else { 0.0 };
    let mut token = Text::default();
    let mut ranges = Vec::new();
    for c in core.chars() {
        if random() < 0.15 {
            token.push(pick(random, &FUZZ_IGNORABLES));
        }
        let start = token.len;
        let base = if styled {
            fuzz_styled_digit(c, random)
        } else {
            c
        };
        token.push(compatibility_char(base, random, rate).encode_utf8(&mut [0; 4]));
        ranges.push((start, token.len));
    }
    if random() < 0.15 {
        token.push(pick(random, &FUZZ_IGNORABLES));
    }
    if kind == RedactionKind::Phone && core.starts_with('+') && random() < 0.3 {
        let count = int(random, 5, 6);
        let tail = fuzz_digits(random, count);
        token.push(&format!(" {tail}"));
    }
    let left = *pick(random, &LEFT_NEIGHBOURS);
    let right = *pick(random, &RIGHT_NEIGHBOURS);
    let offset = utf16_len(left);
    Generated {
        kind,
        text: format!("{left}{}{right}", token.text),
        core: ranges
            .into_iter()
            .map(|(start, end)| (start + offset, end + offset))
            .collect(),
    }
}

/// The 20,009 cases of the reference's seeded fuzz.
pub(crate) fn privacy_fuzz() -> Vec<Generated> {
    let mut cases = Vec::with_capacity(SEEDS as usize * CASES_PER_SEED);
    for seed in 1..=SEEDS {
        let mut prng = Mulberry32::new(seed);
        let mut random = || prng.next();
        for _ in 0..CASES_PER_SEED {
            cases.push(generate(&mut random));
        }
    }
    cases
}

// ---------------------------------------------------------------------------
// privacy-gate.test.ts: the gate corpus, the 216k-style A/B classes, the
// whitespace-context corpus and the whitespace runs.

/// A gate case: its name, text and core UTF-16 ranges.
#[derive(Debug, Clone)]
pub(crate) struct Case {
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) core: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Ascii,
    Fullwidth,
    Math,
    Super,
    Sub,
    Mixed,
}

pub(crate) const DIGIT_STYLES: [Style; 6] = [
    Style::Ascii,
    Style::Fullwidth,
    Style::Math,
    Style::Super,
    Style::Sub,
    Style::Mixed,
];

impl Style {
    const fn name(self) -> &'static str {
        match self {
            Self::Ascii => "ascii",
            Self::Fullwidth => "fullwidth",
            Self::Math => "math",
            Self::Super => "super",
            Self::Sub => "sub",
            Self::Mixed => "mixed",
        }
    }
}

const SUPER: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
const SUB: [char; 10] = ['₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉'];

fn gate_styled_digit(c: char, style: Style, next: &mut dyn FnMut() -> f64) -> char {
    if !c.is_ascii_digit() {
        return c;
    }
    let digit = u32::from(c) - 0x30;
    let chosen = if style == Style::Mixed {
        *pick(
            next,
            &[
                Style::Ascii,
                Style::Fullwidth,
                Style::Math,
                Style::Super,
                Style::Sub,
            ],
        )
    } else {
        style
    };
    match chosen {
        Style::Fullwidth => char::from_u32(0xff10 + digit).unwrap_or(c),
        Style::Math => char::from_u32(0x1d7ce + digit).unwrap_or(c),
        Style::Super => SUPER[digit as usize],
        Style::Sub => SUB[digit as usize],
        Style::Ascii | Style::Mixed => c,
    }
}

/// A token of the gate corpus.
#[derive(Debug, Clone)]
pub(crate) struct TokenSpec {
    pub(crate) kind: RedactionKind,
    prefix: &'static str,
    groups: &'static [&'static str],
    pub(crate) literal: Option<String>,
}

const fn numeric(
    kind: RedactionKind,
    prefix: &'static str,
    groups: &'static [&'static str],
) -> TokenSpec {
    TokenSpec {
        kind,
        prefix,
        groups,
        literal: None,
    }
}

fn literal(kind: RedactionKind, text: &str) -> TokenSpec {
    TokenSpec {
        kind,
        prefix: "",
        groups: &[],
        literal: Some(text.to_owned()),
    }
}

pub(crate) fn numeric_tokens() -> Vec<TokenSpec> {
    use RedactionKind::{Phone, Rrn};
    vec![
        numeric(Rrn, "", &["900101", "1234567"]),
        numeric(Rrn, "", &["870304", "2345678"]),
        numeric(Phone, "", &["010", "1234", "5678"]),
        numeric(Phone, "", &["02", "123", "4567"]),
        numeric(Phone, "", &["070", "1234", "5678"]),
        numeric(Phone, "+82", &["10", "1234", "5678"]),
        numeric(Phone, "+1", &["415", "555", "2671"]),
        numeric(Phone, "(02)", &["123", "4567"]),
    ]
}

pub(crate) fn literal_tokens() -> Vec<TokenSpec> {
    use RedactionKind::{ApiKey, Email};
    vec![
        literal(Email, "jane.doe+plan@example.co.kr"),
        literal(Email, "a@b.co"),
        literal(ApiKey, "sk-proj-abcdefgh12345678"),
        literal(ApiKey, "AKIAIOSFODNN7EXAMPLE"),
        literal(ApiKey, "ghp_abcdefghijklmnopqrstuvwx"),
        literal(ApiKey, "glpat-abcdefghij1234567890"),
    ]
}

pub(crate) fn long_sk_project() -> String {
    format!("sk-proj-{}", "Ab3".repeat(52))
}

pub(crate) fn long_github_pat() -> String {
    format!("github_pat_{}", "a".repeat(93))
}

pub(crate) fn key_tokens() -> Vec<TokenSpec> {
    let key = |text: String| literal(RedactionKind::ApiKey, &text);
    vec![
        key(long_sk_project()),
        key(long_github_pat()),
        key(format!("ghp_{}", "a".repeat(93))),
        key(format!("xoxb-{}", "a".repeat(93))),
        key(format!("glpat-{}", "a".repeat(93))),
        key(format!("sk-{}", "b".repeat(300))),
        key(format!("ghp_{}", "b".repeat(300))),
        key(format!("xoxb-{}", "b".repeat(300))),
        key(format!("glpat-{}", "b".repeat(300))),
        key(format!("github_pat_{}", "b".repeat(300))),
    ]
}

const KEY_JOIN_SEPARATORS: [&str; 7] = [
    "", " ", "\u{200B}", "\u{200C}", "\u{00AD}", "\u{2060}", "\u{FEFF}",
];
pub(crate) const JOIN_SEPARATORS: [&str; 5] = ["", " ", "\u{200B}", "\u{200C}", "\u{00AD}"];

/// A built token: its text and core ranges.
#[derive(Debug, Clone, Default)]
pub(crate) struct Built {
    text: Text,
    core: Vec<(usize, usize)>,
}

fn gate_required_digit(c: char) -> bool {
    let mut buffer = [0; 2];
    c.encode_utf16(&mut buffer).len() == 1 && required_digit(buffer[0])
}

pub(crate) fn build_token(
    spec: &TokenSpec,
    style: Style,
    internal_separator: &str,
    next: &mut dyn FnMut() -> f64,
) -> Built {
    let mut built = Built::default();
    if let Some(literal) = &spec.literal {
        // Every non-separator glyph of a literal is core.
        for c in literal.chars() {
            let start = built.text.len;
            built.text.push(c.encode_utf8(&mut [0; 4]));
            if !(super::tables::is_js_whitespace(c) || matches!(c, '.' | '+' | '-')) {
                built.core.push((start, built.text.len));
            }
        }
        return built;
    }
    let append = |built: &mut Built, source: &str, styled: bool, next: &mut dyn FnMut() -> f64| {
        for c in source.chars() {
            let rendered = if styled {
                gate_styled_digit(c, style, next)
            } else {
                c
            };
            let start = built.text.len;
            built.text.push(rendered.encode_utf8(&mut [0; 4]));
            if gate_required_digit(c) {
                built.core.push((start, built.text.len));
            }
        }
    };
    append(&mut built, spec.prefix, false, next);
    for (index, group) in spec.groups.iter().enumerate() {
        if index > 0 {
            append(&mut built, internal_separator, false, next);
        }
        append(&mut built, group, true, next);
    }
    built
}

pub(crate) fn join_tokens(parts: &[Built], separator: &str) -> Built {
    let mut joined = Built::default();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            joined.text.push(separator);
        }
        let offset = joined.text.len;
        joined.text.push(&part.text.text);
        joined.core.extend(
            part.core
                .iter()
                .map(|&(start, end)| (start + offset, end + offset)),
        );
    }
    joined
}

fn case(name: String, built: Built) -> Case {
    Case {
        name,
        text: built.text.text,
        core: built.core,
    }
}

/// `JSON.stringify` of a separator (none of them is escaped).
fn quoted(separator: &str) -> String {
    format!("\"{separator}\"")
}

/// ADR-019 (10): the named exemptions from the FU-32 no-regression check.
pub(crate) const ADR_OUT_OF_SCOPE_CASES: [&str; 10] = [
    "pair rrn ascii join=\"\"",
    "pair rrn super join=\"\"",
    "pair rrn sub join=\"\"",
    "pair rrn mixed join=\"\"",
    "pair phone ascii join=\"\"",
    "pair phone super join=\"\"",
    "pair phone sub join=\"\"",
    "pair phone mixed join=\"\"",
    "triple rrn/phone/rrn join=\"\"",
    "triple phone join=\"\"",
];

/// The oracle's must-mask exceptions: the exemptions and the glued `ghp_`
/// pair both implementations leave unmasked.
pub(crate) fn is_oracle_must_mask_exception(name: &str) -> bool {
    ADR_OUT_OF_SCOPE_CASES.contains(&name) || name == "key pair ghp_aaaaaaaa join=\"\""
}

/// `buildCases` of the gate.
#[allow(clippy::too_many_lines)]
pub(crate) fn gate_cases() -> Vec<Case> {
    let numeric = numeric_tokens();
    let literals = literal_tokens();
    let keys = key_tokens();
    let (rrn_spec, mobile_spec) = (&numeric[0], &numeric[2]);
    let (email_spec, api_key_spec) = (&literals[0], &literals[2]);
    let mut cases = Vec::new();
    let mut counter: u32 = 0;
    let mut next = || {
        counter += 1;
        Mulberry32::new(0x38c_0000 + counter).next()
    };

    for spec in &numeric {
        for style in DIGIT_STYLES {
            for separator in ["-", "\u{200B}", ""] {
                let built = build_token(spec, style, separator, &mut next);
                cases.push(case(
                    format!(
                        "single {} {} sep={}",
                        spec.kind.as_str(),
                        style.name(),
                        quoted(separator)
                    ),
                    built,
                ));
            }
        }
    }
    for spec in &literals {
        let built = build_token(spec, Style::Ascii, "-", &mut next);
        cases.push(case(
            format!("single {}", spec.literal.as_deref().unwrap_or("")),
            built,
        ));
    }

    for spec in &numeric {
        for separator in JOIN_SEPARATORS {
            for style in [Style::Ascii, Style::Super, Style::Sub, Style::Mixed] {
                let mut prng = Mulberry32::new(0x51 + u32::try_from(cases.len()).unwrap());
                let mut rate = || prng.next();
                let first = build_token(spec, style, "-", &mut rate);
                let second = build_token(spec, style, "-", &mut rate);
                cases.push(case(
                    format!(
                        "pair {} {} join={}",
                        spec.kind.as_str(),
                        style.name(),
                        quoted(separator)
                    ),
                    join_tokens(&[first, second], separator),
                ));
            }
        }
    }
    for separator in JOIN_SEPARATORS {
        let parts = [
            build_token(rrn_spec, Style::Super, "-", &mut next),
            build_token(mobile_spec, Style::Ascii, "-", &mut next),
            build_token(rrn_spec, Style::Super, "-", &mut next),
        ];
        cases.push(case(
            format!("triple rrn/phone/rrn join={}", quoted(separator)),
            join_tokens(&parts, separator),
        ));
        let runs = [
            build_token(mobile_spec, Style::Sub, "-", &mut next),
            build_token(mobile_spec, Style::Sub, "-", &mut next),
            build_token(mobile_spec, Style::Sub, "-", &mut next),
        ];
        cases.push(case(
            format!("triple phone join={}", quoted(separator)),
            join_tokens(&runs, separator),
        ));
    }

    for separator in JOIN_SEPARATORS {
        let rrn =
            |style: Style, next: &mut dyn FnMut() -> f64| build_token(rrn_spec, style, "-", next);
        let phone = |style: Style, next: &mut dyn FnMut() -> f64| {
            build_token(mobile_spec, style, "-", next)
        };
        let orders: [(&str, Built, Built); 6] = [
            (
                "rrn+phone",
                rrn(Style::Super, &mut next),
                phone(Style::Super, &mut next),
            ),
            (
                "phone+rrn",
                phone(Style::Super, &mut next),
                rrn(Style::Super, &mut next),
            ),
            (
                "phone+email",
                phone(Style::Ascii, &mut next),
                build_token(email_spec, Style::Ascii, "-", &mut next),
            ),
            (
                "email+phone",
                build_token(email_spec, Style::Ascii, "-", &mut next),
                phone(Style::Ascii, &mut next),
            ),
            (
                "phone+api",
                phone(Style::Ascii, &mut next),
                build_token(api_key_spec, Style::Ascii, "-", &mut next),
            ),
            (
                "api+phone",
                build_token(api_key_spec, Style::Ascii, "-", &mut next),
                phone(Style::Ascii, &mut next),
            ),
        ];
        for (label, left, right) in orders {
            cases.push(case(
                format!("{label} join={}", quoted(separator)),
                join_tokens(&[left, right], separator),
            ));
        }
        let permutations: [(&str, [Built; 3]); 3] = [
            (
                "rrn+phone+email",
                [
                    rrn(Style::Super, &mut next),
                    phone(Style::Super, &mut next),
                    build_token(email_spec, Style::Ascii, "-", &mut next),
                ],
            ),
            (
                "phone+rrn+api",
                [
                    phone(Style::Super, &mut next),
                    rrn(Style::Super, &mut next),
                    build_token(api_key_spec, Style::Ascii, "-", &mut next),
                ],
            ),
            (
                "api+phone+rrn",
                [
                    build_token(api_key_spec, Style::Ascii, "-", &mut next),
                    phone(Style::Super, &mut next),
                    rrn(Style::Super, &mut next),
                ],
            ),
        ];
        for (label, parts) in permutations {
            cases.push(case(
                format!("{label} join={}", quoted(separator)),
                join_tokens(&parts, separator),
            ));
        }
    }

    let slice = |spec: &TokenSpec, length: usize| -> String {
        spec.literal
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(length)
            .collect()
    };
    for spec in &keys {
        let built = build_token(spec, Style::Ascii, "-", &mut next);
        cases.push(case(format!("single key {}", slice(spec, 16)), built));
    }
    for separator in KEY_JOIN_SEPARATORS {
        for spec in &keys {
            let first = build_token(spec, Style::Ascii, "-", &mut next);
            let second = build_token(spec, Style::Ascii, "-", &mut next);
            cases.push(case(
                format!("key pair {} join={}", slice(spec, 12), quoted(separator)),
                join_tokens(&[first, second], separator),
            ));
        }
        let triple = [
            build_token(&keys[1], Style::Ascii, "-", &mut next),
            build_token(&keys[1], Style::Ascii, "-", &mut next),
            build_token(&keys[1], Style::Ascii, "-", &mut next),
        ];
        cases.push(case(
            format!("key triple github_pat join={}", quoted(separator)),
            join_tokens(&triple, separator),
        ));
    }
    cases
}

/// `generatedAbCorpus` of the gate.
pub(crate) fn gate_ab() -> Vec<Case> {
    let numeric = numeric_tokens();
    let literals = literal_tokens();
    let (rrn_spec, mobile_spec) = (&numeric[0], &numeric[2]);
    let (email_spec, api_key_spec) = (&literals[0], &literals[2]);
    let mut prng = Mulberry32::new(0x38d_0a1b);
    let mut random = || prng.next();
    let random: &mut dyn FnMut() -> f64 = &mut random;
    let mut cases = Vec::new();
    let mut add = |category: &str, name: String, built: Built| {
        cases.push(case(format!("216k {category} {name}"), built));
    };
    for index in 0..500 {
        let spec = pick(random, &numeric).clone();
        let style = *pick(random, &DIGIT_STYLES);
        let separator = *pick(random, &["-", "", "\u{200B}", "."]);
        add(
            "single",
            index.to_string(),
            build_token(&spec, style, separator, random),
        );
    }
    for index in 0..500 {
        let spec = pick(random, &numeric).clone();
        let separator = *pick(random, &["-", "", "\u{200B}", "."]);
        add(
            "mixdigit",
            index.to_string(),
            build_token(&spec, Style::Mixed, separator, random),
        );
    }
    for (category, tokens) in [("same2", 2), ("same3", 3)] {
        for index in 0..400 {
            let chosen = pick(random, &numeric).clone();
            let style = *pick(random, &DIGIT_STYLES);
            let join = *pick(random, &JOIN_SEPARATORS);
            let parts: Vec<Built> = (0..tokens)
                .map(|_| build_token(&chosen, style, "-", random))
                .collect();
            add(
                category,
                format!("{index} join={}", quoted(join)),
                join_tokens(&parts, join),
            );
        }
    }
    for index in 0..400 {
        let join = *pick(random, &JOIN_SEPARATORS);
        let first_spec = (*pick(random, &[rrn_spec, mobile_spec])).clone();
        let style = *pick(random, &DIGIT_STYLES);
        let first = build_token(&first_spec, style, "-", random);
        let second_spec = (*pick(random, &[email_spec, api_key_spec])).clone();
        let second = build_token(&second_spec, Style::Ascii, "-", random);
        add(
            "pairs",
            format!("{index} join={}", quoted(join)),
            join_tokens(&[first, second], join),
        );
    }
    for index in 0..400 {
        let join = *pick(random, &JOIN_SEPARATORS);
        let first = build_token(rrn_spec, Style::Super, "-", random);
        let style = *pick(random, &DIGIT_STYLES);
        let second = build_token(mobile_spec, style, "-", random);
        let third = build_token(api_key_spec, Style::Ascii, "-", random);
        add(
            "perms",
            format!("{index} join={}", quoted(join)),
            join_tokens(&[first, second, third], join),
        );
    }
    cases
}

/// Only ADR-019 (10) same-kind glued numeric windows are exempt.
pub(crate) fn is_out_of_scope_generated(name: &str) -> bool {
    (name.starts_with("216k same2 ") || name.starts_with("216k same3 "))
        && name.ends_with("join=\"\"")
}

/// The tokens of the folded-whitespace tests (`WHITESPACE_TOKEN_CASES`).
pub(crate) const WHITESPACE_TOKENS: [(RedactionKind, &str); 14] = [
    (RedactionKind::Phone, "010-1234-5678"),
    (RedactionKind::Phone, "+82 10-1234-5678"),
    (RedactionKind::Rrn, "900101-1234567"),
    (RedactionKind::Email, "jane.doe+plan@example.co.kr"),
    (RedactionKind::ApiKey, "sk-proj-abcdefgh12345678"),
    (RedactionKind::ApiKey, "tk_live_abcdefgh12345678"),
    (RedactionKind::ApiKey, "pk_live_abcdefgh12345678"),
    (RedactionKind::ApiKey, "ghp_abcdefghijklmnopqrstuvwx"),
    (RedactionKind::ApiKey, "github_pat_abcdefghijklmnopqrstuvwx"),
    (RedactionKind::ApiKey, "glpat-abcdefghij1234567890"),
    (RedactionKind::ApiKey, "AKIAIOSFODNN7EXAMPLE"),
    (RedactionKind::ApiKey, "xoxb-1234567890-abcdefghij"),
    (
        RedactionKind::ApiKey,
        "AIzaSyA1234567890abcdefghijklmnopqrstuvw",
    ),
    (
        RedactionKind::ApiKey,
        "Bearer eyJhbGciOi.eyJzdWIiOi.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
    ),
];

/// `seededWhitespaceCorpus` of the gate.
pub(crate) fn gate_ws() -> Vec<String> {
    let mut prng = Mulberry32::new(0x128a_cf21);
    let mut random = || prng.next();
    let random: &mut dyn FnMut() -> f64 = &mut random;
    let whitespace = [
        " ", "  ", "   ", "\t", "\t ", "\n", "\r\n", "\n\n", " \t ", "\u{3000}", "\u{00A0}",
        "\u{2003}",
    ];
    let numeric: [&[&str]; 5] = [
        &["010", "1234", "5678"],
        &["02", "123", "4567"],
        &["+82", "10", "1234", "5678"],
        &["900101", "1234567"],
        &["870304", "2345678"],
    ];
    let literals: Vec<&str> = WHITESPACE_TOKENS.iter().map(|&(_, token)| token).collect();
    let mut texts = Vec::with_capacity(2_400);
    for _ in 0..2_400 {
        let lead = if random() < 0.5 { "x" } else { "" };
        let before_count = int(random, 0, 4);
        let before: String = (0..before_count)
            .map(|_| *pick(random, &whitespace))
            .collect();
        let after_count = int(random, 1, 3);
        let after: String = (0..after_count)
            .map(|_| *pick(random, &whitespace))
            .collect();
        let after = format!("{after} trailing prose ");
        let mut body = if random() < 0.5 {
            let groups = *pick(random, &numeric);
            let separator = *pick(random, &["-", " ", "\t", "  ", "\n", "\r\n"]);
            groups.join(separator)
        } else {
            (*pick(random, &literals)).to_owned()
        };
        if random() < 0.25 {
            let groups = *pick(random, &numeric);
            let separator = *pick(random, &["-", " ", "\t"]);
            let first = *pick(random, &whitespace);
            let second = *pick(random, &whitespace);
            body = format!("{body}{first}{second}{}", groups.join(separator));
        }
        texts.push(format!("{lead}{before}{body}{after}"));
    }
    texts
}

/// The whitespace characters of "random whitespace runs of length 1..80".
pub(crate) const RUN_WHITESPACE: [&str; 7] = [
    " ", "\t", "\n", "\u{3000}", "\u{00A0}", "\u{2003}", "\u{202F}",
];

/// The inputs of "random whitespace runs of length 1..80 never lose
/// masking", in order.
pub(crate) fn gate_ws_runs() -> Vec<String> {
    let mut prng = Mulberry32::new(0x5e9a);
    let mut random = || prng.next();
    let random: &mut dyn FnMut() -> f64 = &mut random;
    let mut texts = Vec::new();
    for run in 1..=80 {
        for space in RUN_WHITESPACE {
            let chars = space.repeat(run);
            texts.push(format!("tel 010{chars}1234-5678"));
            texts.push(format!("900101{chars}-1234567"));
        }
        let random_run: String = (0..run).map(|_| *pick(random, &RUN_WHITESPACE)).collect();
        texts.push(format!("tel 010{random_run}1234-5678"));
    }
    texts
}

/// The pack's token soup: seeded concatenations of fragments.
pub(crate) fn soup(
    fragments: &[String],
    seed: u32,
    count: usize,
    max_fragments: usize,
) -> Vec<String> {
    let mut prng = Mulberry32::new(seed);
    let mut random = || prng.next();
    let random: &mut dyn FnMut() -> f64 = &mut random;
    (0..count)
        .map(|_| {
            let length = 1 + index(random, max_fragments);
            (0..length)
                .map(|_| pick(random, fragments).as_str())
                .collect()
        })
        .collect()
}

/// `unit.repeat(Math.ceil(size / unit.length))`.
pub(crate) fn repeat_to_size(unit: &str, size: usize) -> String {
    unit.repeat(size.div_ceil(utf16_len(unit)))
}
