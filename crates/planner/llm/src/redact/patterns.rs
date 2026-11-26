//! The scanner's patterns, transcribed from `PATTERNS` in `privacy.ts` in the
//! same order (the order decides how spans of one kind coalesce). The
//! normalised text has no fullwidth digits (NFKC folds them), but the digit
//! class keeps them as the reference does.

use std::sync::LazyLock;

use super::RedactionKind;
use super::matcher::{Node, alt, class, lit, optional, repeat, seq};
use super::tables::{is_ascii_word, is_digit, is_js_whitespace};

/// Where a boundary rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    /// After the match (the reference's `'end'`; no pattern uses `'start'`).
    End,
    /// Before and after.
    Both,
}

impl Boundary {
    pub(super) const fn at_start(self) -> bool {
        matches!(self, Self::Both)
    }

    pub(super) const fn at_end(self) -> bool {
        matches!(self, Self::End | Self::Both)
    }
}

/// One pattern and the rules the scanner applies around its body.
#[derive(Debug)]
pub(super) struct Pattern {
    pub(super) kind: RedactionKind,
    pub(super) body: Node,
    /// `L_max`: the most normalised characters a match can take.
    pub(super) max_length: usize,
    /// The original-character digit boundary (`digitBoundary`).
    pub(super) digit_boundary: Option<Boundary>,
    /// The original-character word boundary (`wordBoundary`).
    pub(super) word_boundary: Option<Boundary>,
    /// `(?<![\w+])` on the original characters (`notWordPlusBefore`).
    pub(super) not_word_plus_before: bool,
    /// `(?<![^\s@<>()\[\],;:'"])` before the body (the email pattern).
    pub(super) email_lookbehind: bool,
    /// `shorterEnd`: the body followed by `(?![0-9０-９])`, retried when the
    /// trailing digit check fails.
    pub(super) shorter_end: bool,
    /// `shorterWordEnd`: the body followed by `(?![A-Za-z0-9_])`.
    pub(super) shorter_word_end: bool,
    /// `exact`: the anchored body validates a shorter end.
    pub(super) exact: bool,
    /// `extendWordRun`: a capped key body extends to the end of its run.
    pub(super) extend_word_run: bool,
    /// `minDigits`.
    pub(super) min_digits: Option<usize>,
    first_ascii: [bool; 128],
}

impl Pattern {
    /// Whether a match can start on this normalised character.
    pub(super) fn can_start_with(&self, c: char) -> bool {
        match self.first_ascii.get(c as usize) {
            Some(&ascii) => ascii,
            None => self.body.can_start_with(c),
        }
    }
}

/// `[.\s\-_/\u2010-\u2015\u2212\u00B7]`.
fn separator(c: char) -> bool {
    matches!(
        c,
        '.' | '-' | '_' | '/' | '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{00B7}'
    ) || is_js_whitespace(c)
}

/// `[^\s@<>()\[\],;:'"]`.
fn email_local(c: char) -> bool {
    !is_email_delimiter(c)
}

/// The characters the email's lookbehind accepts before a match.
pub(super) fn is_email_delimiter(c: char) -> bool {
    matches!(
        c,
        '@' | '<' | '>' | '(' | ')' | '[' | ']' | ',' | ';' | ':' | '\'' | '"'
    ) || is_js_whitespace(c)
}

fn word(c: char) -> bool {
    is_ascii_word(c)
}

fn word_dash(c: char) -> bool {
    is_ascii_word(c) || c == '-'
}

fn upper_digit(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

fn alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn alnum_dash(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

fn one_of_pousr(c: char) -> bool {
    matches!(c, 'p' | 'o' | 'u' | 's' | 'r')
}

fn one_of_baprs(c: char) -> bool {
    matches!(c, 'b' | 'a' | 'p' | 'r' | 's')
}

fn dash_or_underscore(c: char) -> bool {
    matches!(c, '-' | '_')
}

fn one_to_eight(c: char) -> bool {
    matches!(c, '1'..='8')
}

fn one_to_nine(c: char) -> bool {
    matches!(c, '1'..='9')
}

fn three_to_six(c: char) -> bool {
    matches!(c, '3'..='6')
}

fn one_to_five(c: char) -> bool {
    matches!(c, '1'..='5')
}

fn mobile_third(c: char) -> bool {
    matches!(c, '0' | '1' | '6' | '7' | '8' | '9')
}

fn digits(min: usize, max: usize) -> Node {
    repeat(class(is_digit), min, max)
}

/// `SEPARATOR`: at most 32 separator characters (`MAX_SEPARATOR`).
fn separator_run() -> Node {
    repeat(class(separator), 0, 32)
}

/// `REQUIRED_SEPARATOR`.
fn required_separator() -> Node {
    repeat(class(separator), 1, 32)
}

/// `DOMAIN_LABEL`: `[A-Za-z0-9_](?:[A-Za-z0-9_-]{0,61}[A-Za-z0-9_])?`.
fn domain_label() -> Node {
    seq(vec![
        class(word),
        optional(seq(vec![repeat(class(word_dash), 0, 61), class(word)])),
    ])
}

/// `\(\s?D{1,5}\s?\)|D{2,4}`, one group of the `+cc` forms.
fn cc_group() -> Node {
    alt(vec![
        seq(vec![
            lit("("),
            optional(class(is_js_whitespace)),
            digits(1, 5),
            optional(class(is_js_whitespace)),
            lit(")"),
        ]),
        digits(2, 4),
    ])
}

/// `SEP D{3,4} SEP D{4}`, the tail of the Korean forms.
fn kr_tail() -> Vec<Node> {
    vec![separator_run(), digits(3, 4), separator_run(), digits(4, 4)]
}

/// `SEP D{1,2} SEP D{3,4} SEP D{4}` after a country code.
fn area_tail() -> Vec<Node> {
    vec![
        separator_run(),
        digits(1, 2),
        separator_run(),
        digits(3, 4),
        separator_run(),
        digits(4, 4),
    ]
}

fn with(mut nodes: Vec<Node>, tail: Vec<Node>) -> Node {
    nodes.extend(tail);
    seq(nodes)
}

const BASE: Pattern = Pattern {
    kind: RedactionKind::Phone,
    body: Node::Seq(Vec::new()),
    max_length: 0,
    digit_boundary: None,
    word_boundary: None,
    not_word_plus_before: false,
    email_lookbehind: false,
    shorter_end: false,
    shorter_word_end: false,
    exact: false,
    extend_word_run: false,
    min_digits: None,
    first_ascii: [false; 128],
};

fn api_key(body: Node, max_length: usize, extend_word_run: bool) -> Pattern {
    Pattern {
        kind: RedactionKind::ApiKey,
        body,
        max_length,
        word_boundary: Some(Boundary::Both),
        extend_word_run,
        ..BASE
    }
}

#[allow(clippy::too_many_lines)]
fn build() -> Vec<Pattern> {
    let mut patterns = vec![
        Pattern {
            kind: RedactionKind::Email,
            // 320 local + '@' + 8 labels of at most 63 + 8 dots.
            max_length: 840,
            body: seq(vec![
                repeat(class(email_local), 1, 320),
                lit("@"),
                domain_label(),
                repeat(seq(vec![lit("."), domain_label()]), 1, 8),
            ]),
            email_lookbehind: true,
            ..BASE
        },
        api_key(
            seq(vec![
                alt(vec![lit("AKIA"), lit("ASIA")]),
                repeat(class(upper_digit), 16, 16),
            ]),
            20,
            false,
        ),
        // `ghp_` + 256 body characters.
        api_key(
            seq(vec![
                lit("gh"),
                class(one_of_pousr),
                lit("_"),
                repeat(class(alnum), 20, 256),
            ]),
            260,
            true,
        ),
        api_key(
            seq(vec![lit("github_pat_"), repeat(class(word), 20, 256)]),
            267,
            true,
        ),
        api_key(
            seq(vec![
                alt(vec![lit("sk"), lit("tk"), lit("pk")]),
                class(dash_or_underscore),
                repeat(class(word_dash), 8, 256),
            ]),
            259,
            true,
        ),
        api_key(
            seq(vec![
                lit("xox"),
                class(one_of_baprs),
                lit("-"),
                repeat(class(alnum_dash), 10, 256),
            ]),
            261,
            true,
        ),
        Pattern {
            shorter_word_end: true,
            ..api_key(
                seq(vec![lit("AIza"), repeat(class(word_dash), 30, 40)]),
                43,
                false,
            )
        },
        api_key(
            seq(vec![lit("glpat-"), repeat(class(word_dash), 20, 256)]),
            262,
            true,
        ),
        api_key(
            seq(vec![
                alt(vec![lit("Bearer"), lit("bearer")]),
                repeat(class(is_js_whitespace), 1, 32),
                repeat(class(word_dash), 8, 2048),
                lit("."),
                repeat(class(word_dash), 8, 2048),
                lit("."),
                repeat(class(word_dash), 8, 2048),
            ]),
            6200,
            false,
        ),
        Pattern {
            kind: RedactionKind::Rrn,
            // The RRN shares the phone separator class.
            max_length: 45,
            body: seq(vec![
                digits(6, 6),
                separator_run(),
                class(one_to_eight),
                digits(6, 6),
            ]),
            digit_boundary: Some(Boundary::Both),
            exact: true,
            ..BASE
        },
        Pattern {
            // +82-(0)2-123-4567.
            max_length: 120,
            body: with(
                vec![lit("+"), digits(1, 3), separator_run(), lit("(0)")],
                area_tail(),
            ),
            digit_boundary: Some(Boundary::End),
            not_word_plus_before: true,
            ..BASE
        },
        Pattern {
            // (+82) 10-1234-5678.
            max_length: 120,
            body: with(vec![lit("(+"), digits(1, 3), lit(")")], area_tail()),
            digit_boundary: Some(Boundary::End),
            not_word_plus_before: true,
            ..BASE
        },
        Pattern {
            // 0082-10-..., 001-82-10-..., 82-10-....
            max_length: 150,
            body: seq(vec![
                alt(vec![
                    seq(vec![
                        lit("00"),
                        alt(vec![
                            lit("82"),
                            seq(vec![
                                class(one_to_nine),
                                digits(0, 2),
                                separator_run(),
                                lit("82"),
                            ]),
                        ]),
                    ]),
                    lit("82"),
                ]),
                separator_run(),
                optional(seq(vec![lit("(0)"), separator_run()])),
                optional(lit("0")),
                digits(1, 2),
                separator_run(),
                digits(3, 4),
                separator_run(),
                digits(4, 4),
            ]),
            digit_boundary: Some(Boundary::Both),
            not_word_plus_before: true,
            exact: true,
            ..BASE
        },
        Pattern {
            // FU-32's +<cc> followed by 2-4 groups.
            max_length: 167,
            body: seq(vec![
                lit("+"),
                digits(1, 3),
                repeat(seq(vec![separator_run(), cc_group()]), 2, 4),
            ]),
            digit_boundary: Some(Boundary::End),
            not_word_plus_before: true,
            shorter_end: true,
            exact: true,
            ..BASE
        },
        Pattern {
            // The 1-digit-area form (+82-2-..., +81 3-..., +33 1 ...).
            max_length: 200,
            body: seq(vec![
                lit("+"),
                digits(2, 3),
                required_separator(),
                digits(1, 1),
                repeat(seq(vec![required_separator(), cc_group()]), 1, 4),
            ]),
            digit_boundary: Some(Boundary::End),
            not_word_plus_before: true,
            shorter_end: true,
            exact: true,
            min_digits: Some(8),
            ..BASE
        },
        Pattern {
            // Glued E.164: +821012345678.
            max_length: 16,
            body: seq(vec![lit("+"), digits(8, 15)]),
            digit_boundary: Some(Boundary::End),
            not_word_plus_before: true,
            ..BASE
        },
        Pattern {
            // (02), (031), (010), (070), (0505).
            max_length: 120,
            body: with(
                vec![
                    lit("("),
                    optional(class(is_js_whitespace)),
                    lit("0"),
                    alt(vec![
                        seq(vec![lit("1"), class(mobile_third)]),
                        lit("2"),
                        seq(vec![class(three_to_six), class(one_to_five)]),
                        seq(vec![lit("50"), optional(class(is_digit))]),
                        lit("70"),
                        lit("80"),
                    ]),
                    optional(class(is_js_whitespace)),
                    lit(")"),
                ],
                kr_tail(),
            ),
            digit_boundary: Some(Boundary::End),
            exact: true,
            ..BASE
        },
        Pattern {
            // Korean mobile, 070 VoIP and 080 toll-free.
            max_length: 85,
            body: with(
                vec![alt(vec![
                    seq(vec![lit("01"), class(mobile_third)]),
                    lit("070"),
                    lit("080"),
                ])],
                kr_tail(),
            ),
            digit_boundary: Some(Boundary::Both),
            exact: true,
            ..BASE
        },
        Pattern {
            // 050x VoIP.
            max_length: 85,
            body: with(vec![lit("050"), optional(class(is_digit))], kr_tail()),
            digit_boundary: Some(Boundary::Both),
            exact: true,
            ..BASE
        },
        Pattern {
            // Korean landline: 02, 031-065.
            max_length: 85,
            body: with(
                vec![
                    lit("0"),
                    alt(vec![
                        lit("2"),
                        seq(vec![class(three_to_six), class(one_to_five)]),
                    ]),
                ],
                kr_tail(),
            ),
            digit_boundary: Some(Boundary::Both),
            exact: true,
            ..BASE
        },
    ];
    for pattern in &mut patterns {
        let body = &pattern.body;
        for (code, first) in pattern.first_ascii.iter_mut().enumerate() {
            *first = char::from_u32(code as u32).is_some_and(|c| body.can_start_with(c));
        }
    }
    patterns
}

/// The patterns, in the reference's order.
pub(super) static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(build);
