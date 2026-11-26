//! Merging one record's states (PHASE5-PLAN §2.2, §2.5, §2.7, §2.8).
//!
//! A sync round merges three states of a record: the base (the shadow, the
//! server's body when this device last synced it), mine (this device's
//! row now) and theirs (the server's now). The rules, in order:
//!
//! 1. A side that did not change since the base gives way to the other;
//!    two equal sides are that state.
//! 2. A tombstone beats a change: a deletion is never undone by a merge (I5).
//!    When this device's change loses to it, the change goes to the
//!    conflict log.
//! 3. Two bodies merge field by field. A field one side changed takes that
//!    side's value; a field both changed to different values follows its
//!    [`Policy`], and a lost [`Policy::Value`] of this device goes to the
//!    conflict log (I4).
//!    A group of fields ([`Policies::with_groups`]: fields one row's own
//!    rule ties together, DECISIONS D56) merges as one value: when both
//!    sides changed it to different values, all its fields take one side's,
//!    and this device's values that lost go to the conflict log.
//! 4. Every [`Policy::Version`] counter of a field-merged record ends above
//!    each side's counter whose content differs from the merged content.
//!
//! "Theirs" always reached the server first, so it wins every choice a
//! policy leaves to a side (D50). Clocks decide nothing (I8): [`Policy::Latest`]
//! picks the larger value, not the newer write.
//!
//! [`merge_first`] is rule 1–4 without a base (the first enable of a device
//! whose data meets the server's); [`merge_restored`] is the two-way merge
//! of a restored backup pushed to the server, where the restored side wins.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::{Body, Error, Policies, Policy, State, policy};

/// A value this device lost in a merge, for its conflict log.
#[derive(Clone, Debug, PartialEq)]
pub enum Conflict {
    /// Both sides changed `field` (or its group) to different values:
    /// `kept` stayed, this device's `mine` did not. `None` is a field the
    /// body lacks.
    Field {
        field: String,
        mine: Option<Value>,
        kept: Option<Value>,
    },
    /// This device changed a record the other side deleted; the tombstone
    /// stayed. `mine` is this device's body.
    Deleted { mine: Body },
}

/// The result of a merge.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    /// The merged state; `None` only when no side had the record.
    pub state: Option<State>,
    /// What this device lost, in field order.
    pub conflicts: Vec<Conflict>,
}

impl Merged {
    fn keep(state: Option<&State>) -> Self {
        Self {
            state: state.cloned(),
            conflicts: Vec::new(),
        }
    }

    /// Whether the merged state differs from `state`: from theirs, the
    /// record still has to be pushed; from mine, the row has to be written.
    #[must_use]
    pub fn differs_from(&self, state: Option<&State>) -> bool {
        self.state.as_ref() != state
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Winner {
    /// The server's side, which reached it first: a sync round, a first enable.
    Theirs,
    /// This device's: a restored backup pushed to the server.
    Mine,
}

const DELETED: &State = &State::Deleted;

/// The three-way merge of a sync round.
///
/// `None` is a side without the record. A row this device lacks while the
/// base has it was deleted here, so pass `None` for a missing row and the
/// merge reads it as a tombstone. The server keeps every record it was
/// sent, so a `theirs` of `None` with a base reads as unchanged.
///
/// # Errors
///
/// [`Error::BodyTooLarge`] when the field-merged body, mixing large fields
/// of both sides, exceeds the limit. The round then fails as a whole (I7).
pub fn merge(
    policies: &Policies<'_>,
    base: Option<&State>,
    mine: Option<&State>,
    theirs: Option<&State>,
) -> Result<Merged, Error> {
    let mine = match (base, mine) {
        (Some(_), None) => Some(DELETED),
        _ => mine,
    };
    let theirs = theirs.or(base);
    if mine == theirs || mine == base {
        return Ok(Merged::keep(theirs));
    }
    if theirs == base {
        return Ok(Merged::keep(mine));
    }
    match (mine, theirs) {
        (Some(State::Live(mine)), Some(State::Live(theirs))) => {
            let base = match base {
                Some(State::Live(body)) => Some(body.fields()),
                _ => None,
            };
            merge_bodies(policies, base.as_ref(), mine, theirs, Winner::Theirs)
        }
        (Some(State::Live(mine)), Some(State::Deleted)) => Ok(Merged {
            state: Some(State::Deleted),
            conflicts: vec![Conflict::Deleted { mine: mine.clone() }],
        }),
        // Mine is a tombstone. (A side of None equals a base of None and
        // returned above.)
        _ => Ok(Merged::keep(Some(DELETED))),
    }
}

/// The two-way merge of a first enable (PHASE5-PLAN §2.7): this device's
/// data meets the server's for the first time. A record on one side only
/// stays; on both, tombstone first, then field by field with the server's
/// value kept and this device's logged. It is [`merge`] without a base.
///
/// # Errors
///
/// As [`merge`].
pub fn merge_first(
    policies: &Policies<'_>,
    mine: Option<&State>,
    theirs: Option<&State>,
) -> Result<Merged, Error> {
    merge(policies, None, mine, theirs)
}

/// The two-way merge of a restored backup pushed to the server (PHASE5-PLAN
/// §2.8, "복원한 자료를 서버에 올리기"): the restored side wins, a restored
/// live record beats the server's tombstone (the one intended resurrection,
/// I5), a record only the server has stays. Counters still end above the
/// server's, and [`Policy::Latest`] still takes the later value. Nothing is
/// logged: the losing values are the server's.
///
/// # Errors
///
/// As [`merge`].
pub fn merge_restored(
    policies: &Policies<'_>,
    restored: Option<&State>,
    server: Option<&State>,
) -> Result<Merged, Error> {
    match (restored, server) {
        (None, _) => Ok(Merged::keep(server)),
        (Some(State::Live(restored)), Some(State::Live(server))) if restored != server => {
            merge_bodies(policies, None, restored, server, Winner::Mine)
        }
        (Some(restored), _) => Ok(Merged::keep(Some(restored))),
    }
}

fn merge_bodies(
    policies: &Policies<'_>,
    base: Option<&Map<String, Value>>,
    mine: &Body,
    theirs: &Body,
    winner: Winner,
) -> Result<Merged, Error> {
    let mine = mine.fields();
    let theirs = theirs.fields();
    let mut names: BTreeSet<&str> = mine
        .keys()
        .chain(theirs.keys())
        .map(String::as_str)
        .collect();
    if let Some(base) = base {
        names.extend(base.keys().map(String::as_str));
    }
    let grouped = merge_groups(policies, base, &mine, &theirs, winner);
    let mut merged = Map::new();
    let mut conflicts = Vec::new();
    let mut counters = Vec::new();
    for name in names {
        let policy = policies.of(name);
        if policy == Policy::Version {
            counters.push(name);
            continue;
        }
        let (m, t) = (mine.get(name), theirs.get(name));
        let b = base.map(|base| base.get(name));
        let value = if let Some(&(value, lost)) = grouped.get(name) {
            if lost {
                conflicts.push(Conflict::Field {
                    field: name.to_owned(),
                    mine: m.cloned(),
                    kept: value.cloned(),
                });
            }
            value
        } else if m == t || b == Some(t) {
            m
        } else if b == Some(m) {
            t
        } else {
            let value = resolve(policy, m, t, winner);
            if policy.logs_conflicts() && winner == Winner::Theirs {
                conflicts.push(Conflict::Field {
                    field: name.to_owned(),
                    mine: m.cloned(),
                    kept: value.cloned(),
                });
            }
            value
        };
        if let Some(value) = value {
            merged.insert(name.to_owned(), value.clone());
        }
    }
    if !counters.is_empty() {
        let same_as_mine = same_content(&merged, &mine, &counters);
        let same_as_theirs = same_content(&merged, &theirs, &counters);
        for name in counters {
            let value = counter(
                mine.get(name),
                theirs.get(name),
                same_as_mine,
                same_as_theirs,
                winner,
            );
            if let Some(value) = value {
                merged.insert(name.to_owned(), value);
            }
        }
    }
    Ok(Merged {
        state: Some(State::Live(Body::new(&merged)?)),
        conflicts,
    })
}

/// The fields of the groups: each group's fields take the values of the side
/// that changed the group, or the winner's when both changed it to different
/// values. Each field maps to its value and whether this device lost its own
/// value there (logged only when the server's side wins).
fn merge_groups<'v>(
    policies: &Policies<'_>,
    base: Option<&'v Map<String, Value>>,
    mine: &'v Map<String, Value>,
    theirs: &'v Map<String, Value>,
    winner: Winner,
) -> BTreeMap<String, (Option<&'v Value>, bool)> {
    let mut grouped = BTreeMap::new();
    for group in policies.groups() {
        let fields: Vec<&str> = group
            .iter()
            .copied()
            .filter(|field| policies.of(field) != Policy::Version && !grouped.contains_key(*field))
            .collect();
        let pick = |side: &'v Map<String, Value>| -> Vec<Option<&'v Value>> {
            fields.iter().map(|field| side.get(*field)).collect()
        };
        let (m, t) = (pick(mine), pick(theirs));
        let b = base.map(pick);
        let (chosen, both_changed) = if m == t || b.as_ref() == Some(&t) {
            (&m, false)
        } else if b.as_ref() == Some(&m) {
            (&t, false)
        } else {
            match winner {
                Winner::Theirs => (&t, true),
                Winner::Mine => (&m, true),
            }
        };
        for (index, field) in fields.iter().enumerate() {
            let lost = both_changed && winner == Winner::Theirs && m[index] != t[index];
            grouped.insert((*field).to_owned(), (chosen[index], lost));
        }
    }
    grouped
}

/// The value of a field both sides changed to different values.
fn resolve<'v>(
    policy: Policy,
    mine: Option<&'v Value>,
    theirs: Option<&'v Value>,
    winner: Winner,
) -> Option<&'v Value> {
    let preferred = match winner {
        Winner::Theirs => theirs,
        Winner::Mine => mine,
    };
    match policy {
        Policy::Latest => policy::later(mine, theirs),
        Policy::SetOnce if winner == Winner::Theirs => {
            let set = |value: Option<&Value>| value.is_some_and(|value| !value.is_null());
            if set(mine) && !set(theirs) {
                mine
            } else {
                theirs
            }
        }
        // A restored side's unset time stays unset: the restore brings the
        // row back as it was.
        Policy::SetOnce | Policy::Value | Policy::Immutable | Policy::Version => preferred,
    }
}

/// Whether `merged` (which holds no counters yet) has the content of `side`
/// apart from its counters.
fn same_content(merged: &Map<String, Value>, side: &Map<String, Value>, counters: &[&str]) -> bool {
    let side_fields = side
        .keys()
        .filter(|name| !counters.contains(&name.as_str()))
        .count();
    side_fields == merged.len()
        && merged
            .iter()
            .all(|(name, value)| side.get(name) == Some(value))
}

/// A merged counter: the larger of the two, plus one when the merged content
/// differs from the content that went with that larger counter, so that no
/// counter value ever names two contents.
fn counter(
    mine: Option<&Value>,
    theirs: Option<&Value>,
    same_as_mine: bool,
    same_as_theirs: bool,
    winner: Winner,
) -> Option<Value> {
    let (m, t) = (mine.and_then(Value::as_i64), theirs.and_then(Value::as_i64));
    if m.is_none() && t.is_none() {
        // Not a counter on either side: an ordinary choice.
        return match winner {
            Winner::Theirs => theirs.or(mine),
            Winner::Mine => mine.or(theirs),
        }
        .cloned();
    }
    let (m, t) = (m.unwrap_or(0), t.unwrap_or(0));
    let top = m.max(t);
    let bump = (!same_as_theirs && top <= t) || (!same_as_mine && top <= m);
    Some(Value::from(if bump { top.saturating_add(1) } else { top }))
}

#[cfg(test)]
mod tests;
