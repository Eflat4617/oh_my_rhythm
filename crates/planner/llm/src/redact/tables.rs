//! The character classes the scanner needs, as the reference's JavaScript
//! runtime (Node 24, Unicode 17) defines them: `\s`,
//! `\p{Default_Ignorable_Code_Point}` and `\p{Nd}`. The ranges were read
//! from Node; `tests/fixtures/redaction-pack.json` holds Node's ranges and
//! the pack tests compare them with these.

/// `\p{Default_Ignorable_Code_Point}`.
pub(super) const DEFAULT_IGNORABLE: &[(char, char)] = &[
    ('\u{00AD}', '\u{00AD}'),
    ('\u{034F}', '\u{034F}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{115F}', '\u{1160}'),
    ('\u{17B4}', '\u{17B5}'),
    ('\u{180B}', '\u{180F}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{206F}'),
    ('\u{3164}', '\u{3164}'),
    ('\u{FE00}', '\u{FE0F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{FFA0}', '\u{FFA0}'),
    ('\u{FFF0}', '\u{FFF8}'),
    ('\u{1BCA0}', '\u{1BCA3}'),
    ('\u{1D173}', '\u{1D17A}'),
    ('\u{E0000}', '\u{E0FFF}'),
];

/// `\p{Nd}`, the decimal digits.
pub(super) const DECIMAL_DIGIT: &[(char, char)] = &[
    ('\u{0030}', '\u{0039}'),
    ('\u{0660}', '\u{0669}'),
    ('\u{06F0}', '\u{06F9}'),
    ('\u{07C0}', '\u{07C9}'),
    ('\u{0966}', '\u{096F}'),
    ('\u{09E6}', '\u{09EF}'),
    ('\u{0A66}', '\u{0A6F}'),
    ('\u{0AE6}', '\u{0AEF}'),
    ('\u{0B66}', '\u{0B6F}'),
    ('\u{0BE6}', '\u{0BEF}'),
    ('\u{0C66}', '\u{0C6F}'),
    ('\u{0CE6}', '\u{0CEF}'),
    ('\u{0D66}', '\u{0D6F}'),
    ('\u{0DE6}', '\u{0DEF}'),
    ('\u{0E50}', '\u{0E59}'),
    ('\u{0ED0}', '\u{0ED9}'),
    ('\u{0F20}', '\u{0F29}'),
    ('\u{1040}', '\u{1049}'),
    ('\u{1090}', '\u{1099}'),
    ('\u{17E0}', '\u{17E9}'),
    ('\u{1810}', '\u{1819}'),
    ('\u{1946}', '\u{194F}'),
    ('\u{19D0}', '\u{19D9}'),
    ('\u{1A80}', '\u{1A89}'),
    ('\u{1A90}', '\u{1A99}'),
    ('\u{1B50}', '\u{1B59}'),
    ('\u{1BB0}', '\u{1BB9}'),
    ('\u{1C40}', '\u{1C49}'),
    ('\u{1C50}', '\u{1C59}'),
    ('\u{A620}', '\u{A629}'),
    ('\u{A8D0}', '\u{A8D9}'),
    ('\u{A900}', '\u{A909}'),
    ('\u{A9D0}', '\u{A9D9}'),
    ('\u{A9F0}', '\u{A9F9}'),
    ('\u{AA50}', '\u{AA59}'),
    ('\u{ABF0}', '\u{ABF9}'),
    ('\u{FF10}', '\u{FF19}'),
    ('\u{104A0}', '\u{104A9}'),
    ('\u{10D30}', '\u{10D39}'),
    ('\u{10D40}', '\u{10D49}'),
    ('\u{11066}', '\u{1106F}'),
    ('\u{110F0}', '\u{110F9}'),
    ('\u{11136}', '\u{1113F}'),
    ('\u{111D0}', '\u{111D9}'),
    ('\u{112F0}', '\u{112F9}'),
    ('\u{11450}', '\u{11459}'),
    ('\u{114D0}', '\u{114D9}'),
    ('\u{11650}', '\u{11659}'),
    ('\u{116C0}', '\u{116C9}'),
    ('\u{116D0}', '\u{116E3}'),
    ('\u{11730}', '\u{11739}'),
    ('\u{118E0}', '\u{118E9}'),
    ('\u{11950}', '\u{11959}'),
    ('\u{11BF0}', '\u{11BF9}'),
    ('\u{11C50}', '\u{11C59}'),
    ('\u{11D50}', '\u{11D59}'),
    ('\u{11DA0}', '\u{11DA9}'),
    ('\u{11DE0}', '\u{11DE9}'),
    ('\u{11F50}', '\u{11F59}'),
    ('\u{16130}', '\u{16139}'),
    ('\u{16A60}', '\u{16A69}'),
    ('\u{16AC0}', '\u{16AC9}'),
    ('\u{16B50}', '\u{16B59}'),
    ('\u{16D70}', '\u{16D79}'),
    ('\u{1CCF0}', '\u{1CCF9}'),
    ('\u{1D7CE}', '\u{1D7FF}'),
    ('\u{1E140}', '\u{1E149}'),
    ('\u{1E2F0}', '\u{1E2F9}'),
    ('\u{1E4F0}', '\u{1E4F9}'),
    ('\u{1E5F1}', '\u{1E5FA}'),
    ('\u{1E950}', '\u{1E959}'),
    ('\u{1FBF0}', '\u{1FBF9}'),
];

/// JavaScript's `\s` (WhiteSpace and LineTerminator). Unlike Rust's
/// `char::is_whitespace` it takes U+FEFF and leaves U+0085 out.
pub(super) const JS_WHITESPACE: &[(char, char)] = &[
    ('\u{0009}', '\u{000D}'),
    ('\u{0020}', '\u{0020}'),
    ('\u{00A0}', '\u{00A0}'),
    ('\u{1680}', '\u{1680}'),
    ('\u{2000}', '\u{200A}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202F}', '\u{202F}'),
    ('\u{205F}', '\u{205F}'),
    ('\u{3000}', '\u{3000}'),
    ('\u{FEFF}', '\u{FEFF}'),
];

pub(crate) fn in_ranges(ranges: &[(char, char)], c: char) -> bool {
    ranges
        .binary_search_by(|&(low, high)| {
            if high < c {
                std::cmp::Ordering::Less
            } else if low > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `/\p{Default_Ignorable_Code_Point}/u`.
pub(crate) fn is_default_ignorable(c: char) -> bool {
    !c.is_ascii() && in_ranges(DEFAULT_IGNORABLE, c)
}

/// `/^\p{Nd}$/u`.
pub(super) fn is_decimal_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && in_ranges(DECIMAL_DIGIT, c))
}

/// `/^\s$/u`.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ') || (!c.is_ascii() && in_ranges(JS_WHITESPACE, c))
}

/// An ASCII or fullwidth digit (`[0-9０-９]`, the patterns' digit).
pub(super) const fn is_digit(c: char) -> bool {
    matches!(c, '0'..='9' | '\u{FF10}'..='\u{FF19}')
}

/// `[A-Za-z0-9_]`, JavaScript's `\w`.
pub(super) const fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// A word character of the original text: `\w` or its fullwidth form, which
/// NFKC folds to ASCII before the patterns run.
pub(super) const fn is_original_word(c: char) -> bool {
    is_ascii_word(c)
        || matches!(
            c,
            '\u{FF10}'..='\u{FF19}' | '\u{FF21}'..='\u{FF3A}' | '\u{FF3F}' | '\u{FF41}'..='\u{FF5A}'
        )
}

/// `[A-Za-z0-9_-]`, the run a capped key body extends to.
pub(super) const fn is_word_run(c: char) -> bool {
    is_ascii_word(c) || c == '-'
}

/// A superscript or subscript digit (`No`, not `Nd`): a footnote marker
/// unless a whole token is written in them.
pub(super) const fn is_super_sub_digit(c: char) -> bool {
    matches!(
        c,
        '\u{2070}' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}' | '\u{2074}'..='\u{2079}' | '\u{2080}'..='\u{2089}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ranges_are_sorted_and_disjoint() {
        for ranges in [DEFAULT_IGNORABLE, DECIMAL_DIGIT, JS_WHITESPACE] {
            for pair in ranges.windows(2) {
                assert!(pair[0].0 <= pair[0].1 && pair[0].1 < pair[1].0, "{pair:?}");
            }
        }
    }

    #[test]
    fn classes_follow_javascript() {
        assert!(is_js_whitespace('\u{FEFF}') && is_js_whitespace('\u{3000}'));
        assert!(!is_js_whitespace('\u{0085}') && !is_js_whitespace('\u{180E}'));
        assert!(is_default_ignorable('\u{200B}') && is_default_ignorable('\u{E0020}'));
        assert!(is_default_ignorable('\u{2065}') && !is_default_ignorable('a'));
        assert!(
            is_decimal_digit('7') && is_decimal_digit('\u{1D7CE}') && is_decimal_digit('\u{FF19}')
        );
        assert!(!is_decimal_digit('\u{00B2}') && !is_decimal_digit('\u{2460}'));
    }
}
