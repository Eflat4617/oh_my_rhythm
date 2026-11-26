//! Fields a row's CHECK ties together merge as one value (DECISIONS D56):
//! every CHECK of every table a record type reads, taken from the live
//! schema of a fresh profile, names at most one of the type's groups. A
//! field-by-field merge of two columns one CHECK ties would write a row the
//! CHECK refuses, and the round would fail at every try. An immutable field
//! (`id`, `created_at`) of a record keyed by its generated `id` holds one
//! value on both sides, so a CHECK over it ties nothing, and it is in no
//! group: a group holding it beside a set-once `deleted_at` made a merge
//! without a shadow (a first enable) take the server's live row over this
//! device's deletion (task B29).
use std::collections::BTreeSet;

use rhythm_device_sync::Policy;

use super::{registry, KeyOf};
use crate::device_sync::records::tests::with_connection;

/// The expressions of the CHECK constraints in a `CREATE TABLE` statement,
/// column constraints and table constraints alike.
pub(crate) fn checks(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(bytes, index),
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                if !sql[start..index].eq_ignore_ascii_case("check") {
                    continue;
                }
                let mut open = index;
                while open < bytes.len() && bytes[open].is_ascii_whitespace() {
                    open += 1;
                }
                if bytes.get(open) != Some(&b'(') {
                    continue;
                }
                let close = closing(bytes, open);
                found.push(sql[open + 1..close].to_owned());
                index = close + 1;
            }
            _ => index += 1,
        }
    }
    found
}

/// The index past a quoted string or identifier starting at `start`.
fn skip_quoted(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    index
}

/// The index of the parenthesis that closes the one at `open`.
fn closing(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0_usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                index = skip_quoted(bytes, index);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
        index += 1;
    }
    panic!("an unclosed CHECK");
}

/// The names an expression uses as columns: bare and quoted identifiers,
/// lowercased, outside string literals and not called as functions.
pub(crate) fn identifiers(expression: &str) -> BTreeSet<String> {
    let bytes = expression.as_bytes();
    let mut names = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' => index = skip_quoted(bytes, index),
            b'"' | b'`' => {
                let end = skip_quoted(bytes, index);
                names.insert(expression[index + 1..end - 1].to_ascii_lowercase());
                index = end;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                let mut next = index;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if bytes.get(next) != Some(&b'(') {
                    names.insert(expression[start..index].to_ascii_lowercase());
                }
            }
            _ => index += 1,
        }
    }
    names
}

#[test]
fn checks_and_their_columns_are_read_from_create_table() {
    let sql = "CREATE TABLE t(
      a TEXT NOT NULL CHECK (a IN ('x', 'check (b)')), -- CHECK (c) in a comment
      \"b\" INTEGER CHECK(length(\"b\") > 0),
      c TEXT,
      d TEXT,
      CHECK ((c IS NULL) = (d IS NULL) AND date(c) <> 'it''s')
    )";
    let found = checks(sql);
    assert_eq!(found.len(), 3, "{found:?}");
    let columns: Vec<Vec<String>> = found
        .iter()
        .map(|check| identifiers(check).into_iter().collect())
        .collect();
    assert!(columns[0].contains(&"a".to_owned()));
    assert!(!columns[0].iter().any(|name| name == "b"));
    assert!(columns[1].contains(&"b".to_owned()));
    assert!(!columns[1].iter().any(|name| name == "length"));
    assert!(columns[2].contains(&"c".to_owned()) && columns[2].contains(&"d".to_owned()));
    assert!(!columns[2].iter().any(|name| name == "date"));
}

/// A record type keyed by the generated `id` of its one table: two sides of
/// one record never hold two values of an immutable field.
fn by_id(kind: &dyn super::Kind) -> bool {
    matches!(kind.watches().as_slice(), [watch] if matches!(watch.key, KeyOf::Columns(["id"])))
}

#[test]
fn every_check_over_two_synced_fields_is_inside_one_group() {
    let (_directory, store) = crate::storage::temp_store();
    let mut missing = Vec::new();
    for kind in registry() {
        let policies = kind.policies();
        let groups = policies.groups();
        let mut seen = BTreeSet::new();
        let mut fields = BTreeSet::new();
        for watch in kind.watches() {
            fields.extend(
                watch
                    .columns
                    .iter()
                    .map(|column| kind.field(watch.table, column)),
            );
        }
        for group in groups {
            assert!(
                group.len() >= 2,
                "{}: a group of one field {group:?}",
                kind.name()
            );
            for field in *group {
                assert!(
                    seen.insert(*field),
                    "{}: {field} is in two groups",
                    kind.name()
                );
                assert!(
                    fields.contains(field),
                    "{}: the group field {field} is not a field of the record",
                    kind.name()
                );
                assert_ne!(
                    policies.of(field),
                    Policy::Version,
                    "{}: a counter in a group: {field}",
                    kind.name()
                );
                assert!(
                    !(by_id(kind.as_ref()) && policies.of(field) == Policy::Immutable),
                    "{}: an immutable field in a group: {field}",
                    kind.name()
                );
            }
        }
        for watch in kind.watches() {
            let sql: String = with_connection(&store, |connection| {
                connection
                    .query_row(
                        "SELECT sql FROM sqlite_master WHERE type='table' AND name=?1",
                        [watch.table],
                        |row| row.get(0),
                    )
                    .unwrap()
            });
            let notice;
            let keys: &[&str] = match watch.key {
                KeyOf::Columns(columns) => columns,
                KeyOf::Fixed(_) => &[],
                KeyOf::Notice(column) => {
                    notice = [column];
                    &notice
                }
            };
            for check in checks(&sql) {
                let named = identifiers(&check);
                let tied: BTreeSet<&str> = watch
                    .columns
                    .iter()
                    .filter(|column| named.contains(&column.to_ascii_lowercase()))
                    .filter(|column| !keys.contains(column))
                    .map(|column| kind.field(watch.table, column))
                    .filter(|field| {
                        !(by_id(kind.as_ref()) && policies.of(field) == Policy::Immutable)
                    })
                    .collect();
                if tied.len() < 2 {
                    continue;
                }
                let grouped = groups
                    .iter()
                    .any(|group| tied.iter().all(|field| group.contains(field)));
                if !grouped {
                    missing.push(format!("{} ({}): {tied:?}", kind.name(), watch.table));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "fields a CHECK ties together must be in one group of their record type (DECISIONS D56; docs/agents/sync.md):\n{}",
        missing.join("\n")
    );
}
