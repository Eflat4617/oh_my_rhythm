//! Field policies: what a field keeps when both sides changed it to
//! different values (PHASE5-PLAN §2.2).
//!
//! A field only one side changed takes that side's value whatever its
//! policy; a policy decides only the both-changed case.

use std::cmp::Ordering;

use serde_json::Value;

/// How a field merges when both sides changed it to different values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Policy {
    /// Ordinary data: the value that reached the server first stays, and
    /// this device's value goes to its conflict log. JSON columns are one
    /// value: their insides never merge.
    Value,
    /// An optimistic-concurrency counter (`version` of D12 tables, Rhythm
    /// rules, availability). Not decided per field: when both sides changed
    /// the record, the merged counter is above every counter that went with
    /// different content, so an approval prepared against either side's
    /// version is refused afterwards (412). See [`crate::merge`].
    Version,
    /// A last-change time (`updated_at`, `synced_at`): the later value.
    Latest,
    /// A time set once (`deleted_at`, `read_at`, `saved_at`, `trashed_at`,
    /// `settled_at`): a set value beats an unset one (absent or null), and
    /// between two set values the server's stays.
    SetOnce,
    /// Fixed at creation (`id`, `created_at`): the server's value.
    Immutable,
}

impl Policy {
    /// The policy a field's name implies: `id` and `created_at` are
    /// [`Policy::Immutable`]; `version` is [`Policy::Version`]; `updated_at`,
    /// `synced_at` and names ending in `_updated_at` or `_synced_at` are
    /// [`Policy::Latest`]; `deleted_at`, `read_at`, `saved_at`, `trashed_at`
    /// and `settled_at` are [`Policy::SetOnce`]; anything else is
    /// [`Policy::Value`].
    #[must_use]
    pub fn conventional(field: &str) -> Self {
        match field {
            "id" | "created_at" => Self::Immutable,
            "version" => Self::Version,
            "updated_at" | "synced_at" => Self::Latest,
            "deleted_at" | "read_at" | "saved_at" | "trashed_at" | "settled_at" => Self::SetOnce,
            _ if field.ends_with("_updated_at") || field.ends_with("_synced_at") => Self::Latest,
            _ => Self::Value,
        }
    }

    /// Whether a lost value of this policy is a conflict to log. Differences
    /// in times and counters are not (PHASE5-PLAN §2.2).
    #[must_use]
    pub fn logs_conflicts(self) -> bool {
        matches!(self, Self::Value)
    }
}

/// A record type's field policies: the fields listed, and
/// [`Policy::conventional`] for every other field; and its groups of fields
/// that merge as one value.
///
/// A **group** is fields a rule of one row ties together, such as a CHECK
/// over a focus session's state and end (DECISIONS D56): merged one by one,
/// the server's state and this device's end could make a row the rule
/// refuses, and a round that writes it would fail every time. When both
/// sides changed a group to different values, every field of it takes one
/// side's value, the server's in a round (this device's go to the conflict
/// log), whatever the fields' own policies. A counter ([`Policy::Version`])
/// is never part of a group: it follows the record's content. A field
/// belongs to one group at most; one listed in several takes the first.
#[derive(Clone, Copy, Debug)]
pub struct Policies<'a> {
    listed: &'a [(&'a str, Policy)],
    groups: &'a [&'a [&'a str]],
}

impl<'a> Policies<'a> {
    /// Conventional policies for every field, and no group.
    pub const CONVENTIONAL: Policies<'static> = Policies {
        listed: &[],
        groups: &[],
    };

    /// The fields in `listed` take their policy; the others their
    /// conventional one. No group.
    #[must_use]
    pub const fn new(listed: &'a [(&'a str, Policy)]) -> Self {
        Self {
            listed,
            groups: &[],
        }
    }

    /// These policies, with `groups` of fields that merge as one value.
    #[must_use]
    pub const fn with_groups(self, groups: &'a [&'a [&'a str]]) -> Self {
        Self {
            listed: self.listed,
            groups,
        }
    }

    /// The groups of fields that merge as one value.
    #[must_use]
    pub fn groups(&self) -> &'a [&'a [&'a str]] {
        self.groups
    }

    /// The policy of `field`.
    #[must_use]
    pub fn of(&self, field: &str) -> Policy {
        self.listed
            .iter()
            .find(|(name, _)| *name == field)
            .map_or_else(|| Policy::conventional(field), |(_, policy)| *policy)
    }
}

/// The later of two values for [`Policy::Latest`]: a deterministic choice
/// that does not depend on which side is which.
///
/// Absent sorts first, then null, booleans, numbers, strings, arrays and
/// objects. Numbers compare by value; two strings that both read as RFC 3339
/// times compare as instants (so `…00Z` and `…00.5Z` order by time, not
/// text); anything else, and every tie, by canonical text.
#[must_use]
pub fn later<'v>(left: Option<&'v Value>, right: Option<&'v Value>) -> Option<&'v Value> {
    if compare_latest(left, right) == Ordering::Less {
        right
    } else {
        left
    }
}

fn compare_latest(left: Option<&Value>, right: Option<&Value>) -> Ordering {
    let rank = |value: Option<&Value>| match value {
        None => 0,
        Some(Value::Null) => 1,
        Some(Value::Bool(_)) => 2,
        Some(Value::Number(_)) => 3,
        Some(Value::String(_)) => 4,
        Some(Value::Array(_)) => 5,
        Some(Value::Object(_)) => 6,
    };
    let by_kind = match (left, right) {
        (Some(Value::Bool(left)), Some(Value::Bool(right))) => left.cmp(right),
        (Some(Value::Number(left)), Some(Value::Number(right))) => compare_numbers(left, right),
        (Some(Value::String(left)), Some(Value::String(right))) => {
            match (
                left.parse::<jiff::Timestamp>(),
                right.parse::<jiff::Timestamp>(),
            ) {
                (Ok(left), Ok(right)) => left.cmp(&right),
                _ => Ordering::Equal,
            }
        }
        _ => rank(left).cmp(&rank(right)),
    };
    by_kind.then_with(|| {
        let text = |value: Option<&Value>| value.map(crate::canonical::to_string);
        text(left).cmp(&text(right))
    })
}

fn compare_numbers(left: &serde_json::Number, right: &serde_json::Number) -> Ordering {
    if let (Some(left), Some(right)) = (left.as_i64(), right.as_i64()) {
        return left.cmp(&right);
    }
    if let (Some(left), Some(right)) = (left.as_u64(), right.as_u64()) {
        return left.cmp(&right);
    }
    // A float, or a u64 above i64::MAX against a negative integer.
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left.total_cmp(&right),
        _ => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_imply_their_policies() {
        for (field, policy) in [
            ("id", Policy::Immutable),
            ("created_at", Policy::Immutable),
            ("version", Policy::Version),
            ("updated_at", Policy::Latest),
            ("synced_at", Policy::Latest),
            ("profile_updated_at", Policy::Latest),
            ("feed_synced_at", Policy::Latest),
            ("deleted_at", Policy::SetOnce),
            ("read_at", Policy::SetOnce),
            ("saved_at", Policy::SetOnce),
            ("trashed_at", Policy::SetOnce),
            ("settled_at", Policy::SetOnce),
            ("title", Policy::Value),
            ("due_at", Policy::Value),
            ("seq", Policy::Value),
            ("versions", Policy::Value),
        ] {
            assert_eq!(Policy::conventional(field), policy, "{field}");
        }
        let policies = Policies::new(&[("seq", Policy::Version), ("id", Policy::Value)]);
        assert!(policies.groups().is_empty());
        let grouped = policies.with_groups(&[&["state", "ended_at"]]);
        assert_eq!(grouped.groups(), &[&["state", "ended_at"][..]]);
        assert_eq!(grouped.of("seq"), Policy::Version);
        assert_eq!(policies.of("seq"), Policy::Version);
        assert_eq!(policies.of("id"), Policy::Value);
        assert_eq!(policies.of("version"), Policy::Version);
        assert_eq!(Policies::CONVENTIONAL.of("title"), Policy::Value);
        assert!(Policy::Value.logs_conflicts());
        for policy in [
            Policy::Version,
            Policy::Latest,
            Policy::SetOnce,
            Policy::Immutable,
        ] {
            assert!(!policy.logs_conflicts());
        }
    }

    #[test]
    fn the_later_value_is_chosen_whichever_side_holds_it() {
        let pairs = [
            (json!(5), json!(17)),
            (json!(-3), json!(0)),
            (json!(1), json!(1.5)),
            (json!(1), json!(1.0)),
            (
                json!(9_223_372_036_854_775_807_i64),
                json!(18_446_744_073_709_551_615_u64),
            ),
            (
                json!("2026-11-24T08:45:00Z"),
                json!("2026-11-24T08:45:00.5Z"),
            ),
            (
                json!("2026-11-24T10:00:00+09:00"),
                json!("2026-11-24T02:00:00Z"),
            ),
            (
                json!("2026-11-24T08:45:00.000Z"),
                json!("2026-11-24T08:45:00.001Z"),
            ),
            (json!("a"), json!("b")),
            (Value::Null, json!(0)),
            (json!(false), json!(true)),
        ];
        for (earlier, later_value) in &pairs {
            assert_eq!(
                later(Some(earlier), Some(later_value)),
                Some(later_value),
                "{earlier} {later_value}"
            );
            assert_eq!(
                later(Some(later_value), Some(earlier)),
                Some(later_value),
                "{earlier} {later_value}"
            );
        }
        let set = json!(1);
        assert_eq!(later(None, Some(&set)), Some(&set));
        assert_eq!(later(Some(&set), None), Some(&set));
        assert_eq!(later(Some(&Value::Null), None), Some(&Value::Null));
    }
}
