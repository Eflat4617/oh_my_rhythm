//! Properties of the merge and of the shared texts (PHASE5-PLAN §2.11
//! "순수"): one-sided changes win, tombstones win, merges are deterministic,
//! counters only grow and every value this device loses is logged.
//!
//! Runs per property: `DEVICE_SYNC_PROPERTY_RUNS` (512 by default). The seed
//! is fixed (`DEVICE_SYNC_PROPERTY_SEED` picks another), so a failure
//! repeats.

// Helpers outside #[test] functions unwrap too.
#![allow(clippy::unwrap_used)]

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use rhythm_device_sync::canonical;
use rhythm_device_sync::policy::later;
use rhythm_device_sync::{
    Body, Conflict, Digest, PairingCode, Policies, Policy, Record, RecordKey, RecordType, State,
    merge, merge_restored,
};
use serde_json::{Map, Value, json};

fn config() -> Config {
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|raw| raw.parse::<u64>().ok())
    };
    Config {
        cases: env("DEVICE_SYNC_PROPERTY_RUNS")
            .and_then(|runs| u32::try_from(runs).ok())
            .filter(|runs| *runs > 0)
            .unwrap_or(512),
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(env("DEVICE_SYNC_PROPERTY_SEED").unwrap_or(20_261_124)),
        ..Config::default()
    }
}

/// The fields of the generated records, one of each policy and a few more.
const FIELDS: [&str; 8] = [
    "id",
    "created_at",
    "version",
    "updated_at",
    "deleted_at",
    "read_at",
    "title",
    "rule",
];
const POLICIES: Policies<'static> = Policies::CONVENTIONAL;
/// The same fields with a group tying a value, a JSON value and a time set
/// once together, as a row's CHECK ties its columns (DECISIONS D56).
const GROUP: [&str; 3] = ["title", "rule", "read_at"];
const GROUPED: Policies<'static> = Policies::CONVENTIONAL.with_groups(&[&GROUP]);

fn value_of(field: &str) -> BoxedStrategy<Option<Value>> {
    let value: BoxedStrategy<Value> = match field {
        "updated_at" => prop_oneof![
            (0_i64..4).prop_map(Value::from),
            prop::sample::select(vec![
                "2026-11-24T08:00:00Z",
                "2026-11-24T08:00:00.5Z",
                "2026-11-24T17:00:00+09:00",
            ])
            .prop_map(Value::from),
        ]
        .boxed(),
        "deleted_at" | "read_at" => {
            prop_oneof![Just(Value::Null), (1_i64..4).prop_map(Value::from)].boxed()
        }
        "rule" => prop_oneof![
            Just(Value::Null),
            Just(json!({"days": [1], "hours": 2})),
            Just(json!({"days": [1, 2], "hours": 2})),
            Just(json!([1, 2])),
        ]
        .boxed(),
        _ => prop_oneof![
            Just(Value::Null),
            (0_i64..3).prop_map(Value::from),
            prop::sample::select(vec!["a", "b", "숙제"]).prop_map(Value::from),
        ]
        .boxed(),
    };
    // A field may be absent, as in a body from an older schema.
    prop_oneof![1 => Just(None), 6 => value.prop_map(Some)].boxed()
}

fn fields() -> impl Strategy<Value = Vec<Option<Value>>> {
    FIELDS
        .iter()
        .map(|field| value_of(field))
        .collect::<Vec<_>>()
}

/// How one side moved from the base.
#[derive(Clone, Debug)]
struct Side {
    kind: u8,
    edits: Vec<bool>,
    values: Vec<Option<Value>>,
    bump: i64,
}

fn side() -> impl Strategy<Value = Side> {
    (
        0_u8..10,
        prop::collection::vec(prop::bool::weighted(0.35), FIELDS.len()),
        fields(),
        0_i64..3,
    )
        .prop_map(|(kind, edits, values, bump)| Side {
            kind,
            edits,
            values,
            bump,
        })
}

fn version_of(fields: &Map<String, Value>) -> i64 {
    fields.get("version").and_then(Value::as_i64).unwrap_or(0)
}

fn body(values: &[Option<Value>], version: i64) -> Body {
    let mut map = Map::new();
    for (field, value) in FIELDS.iter().zip(values) {
        if let Some(value) = value {
            map.insert((*field).to_owned(), value.clone());
        }
    }
    // Every live body of a D12 table has its counter.
    map.insert("version".into(), Value::from(version.max(1)));
    Body::new(&map).unwrap()
}

fn base_state(kind: u8, values: &[Option<Value>], version: i64) -> Option<State> {
    match kind {
        0 => None,
        1 => Some(State::Deleted),
        _ => Some(State::Live(body(values, version))),
    }
}

/// A side's state: unchanged, gone, made anew or edited. A device never
/// lowers a counter, so a changed body's counter is at least the base's.
fn side_state(
    base: &Option<State>,
    base_values: &[Option<Value>],
    side: &Side,
    tombstone: bool,
) -> Option<State> {
    let base_version = base
        .as_ref()
        .and_then(State::body)
        .map_or(1, |body| version_of(&body.fields()));
    match side.kind {
        0..=2 => base.clone(),
        3 => {
            if tombstone {
                Some(State::Deleted)
            } else {
                None
            }
        }
        4 => Some(State::Live(body(&side.values, base_version + side.bump))),
        _ => {
            let values: Vec<Option<Value>> = base_values
                .iter()
                .zip(&side.values)
                .zip(&side.edits)
                .map(|((old, new), edit)| if *edit { new.clone() } else { old.clone() })
                .collect();
            Some(State::Live(body(&values, base_version + side.bump)))
        }
    }
}

#[derive(Clone, Debug)]
struct Case {
    base: Option<State>,
    mine: Option<State>,
    theirs: Option<State>,
}

fn case() -> impl Strategy<Value = Case> {
    (0_u8..10, fields(), 1_i64..4, side(), side()).prop_map(
        |(kind, values, version, mine, theirs)| {
            let base = base_state(kind, &values, version);
            Case {
                mine: side_state(&base, &values, &mine, false),
                theirs: side_state(&base, &values, &theirs, true),
                base,
            }
        },
    )
}

/// The sides as the merge reads them.
fn effective(case: &Case) -> (Option<State>, Option<State>) {
    let mine = if case.base.is_some() && case.mine.is_none() {
        Some(State::Deleted)
    } else {
        case.mine.clone()
    };
    (mine, case.theirs.clone().or_else(|| case.base.clone()))
}

fn live_fields(state: &Option<State>) -> Option<Map<String, Value>> {
    state.as_ref().and_then(State::body).map(Body::fields)
}

fn content(fields: &Map<String, Value>) -> Map<String, Value> {
    fields
        .iter()
        .filter(|(name, _)| *name != "version")
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn an_unchanged_side_gives_way(case in case()) {
        let merged = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, theirs) = effective(&case);
        if mine == case.base || mine == theirs {
            prop_assert_eq!(&merged.state, &theirs);
            prop_assert!(merged.conflicts.is_empty());
        } else if theirs == case.base {
            prop_assert_eq!(&merged.state, &mine);
            prop_assert!(merged.conflicts.is_empty());
        }
    }

    #[test]
    fn a_tombstone_that_is_a_change_wins(case in case()) {
        let merged = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, theirs) = effective(&case);
        let deleted = |side: &Option<State>| *side == Some(State::Deleted) && *side != case.base;
        if deleted(&mine) || deleted(&theirs) {
            prop_assert_eq!(merged.state, Some(State::Deleted));
        }
    }

    #[test]
    fn merging_is_deterministic(case in case()) {
        let first = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        // The same states after a trip through the wire's text.
        let reread = |state: &Option<State>| state.as_ref().map(|state| match state {
            State::Live(body) => State::Live(Body::parse(&serde_json::to_string(body).unwrap()).unwrap()),
            State::Deleted => State::Deleted,
        });
        let second = merge(&POLICIES, reread(&case.base).as_ref(), reread(&case.mine).as_ref(), reread(&case.theirs).as_ref()).unwrap();
        prop_assert_eq!(first, second);
    }

    #[test]
    fn fields_follow_the_side_that_changed_them_or_their_policy(case in case()) {
        let merged = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, theirs) = effective(&case);
        let (Some(m), Some(t), Some(r)) = (live_fields(&mine), live_fields(&theirs), live_fields(&merged.state)) else {
            return Ok(());
        };
        if mine == case.base || theirs == case.base || mine == theirs {
            return Ok(());
        }
        let b = live_fields(&case.base);
        for field in FIELDS.iter().filter(|field| **field != "version") {
            let (mv, tv, rv) = (m.get(*field), t.get(*field), r.get(*field));
            let bv = b.as_ref().map(|b| b.get(*field));
            if mv == tv || bv == Some(tv) {
                prop_assert_eq!(rv, mv, "{}", field);
            } else if bv == Some(mv) {
                prop_assert_eq!(rv, tv, "{}", field);
            } else {
                let set = |value: Option<&Value>| value.is_some_and(|value| !value.is_null());
                let expected = match POLICIES.of(field) {
                    Policy::Latest => later(mv, tv),
                    Policy::SetOnce if set(mv) && !set(tv) => mv,
                    _ => tv,
                };
                prop_assert_eq!(rv, expected, "{}", field);
            }
        }
    }

    #[test]
    fn counters_only_grow_and_never_name_two_contents(case in case()) {
        let merged = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, theirs) = effective(&case);
        let (Some(m), Some(t), Some(r)) = (live_fields(&mine), live_fields(&theirs), live_fields(&merged.state)) else {
            return Ok(());
        };
        let (mv, tv, rv) = (version_of(&m), version_of(&t), version_of(&r));
        prop_assert!(rv >= mv.max(tv), "{} < max({}, {})", rv, mv, tv);
        if mine != case.base && theirs != case.base && mine != theirs {
            if content(&r) != content(&m) {
                prop_assert!(rv > mv, "content changed from mine at {}", mv);
            }
            if content(&r) != content(&t) {
                prop_assert!(rv > tv, "content changed from theirs at {}", tv);
            }
        }
    }

    #[test]
    fn every_value_this_device_loses_is_logged(case in case()) {
        let merged = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, _) = effective(&case);
        let changed = mine != case.base;
        match (&mine, &merged.state) {
            (Some(State::Live(body)), Some(State::Deleted)) if changed => {
                prop_assert_eq!(merged.conflicts, vec![Conflict::Deleted { mine: body.clone() }]);
            }
            (Some(State::Live(body)), Some(State::Live(result))) => {
                let (m, r) = (body.fields(), result.fields());
                let b = live_fields(&case.base);
                let mut expected = Vec::new();
                for field in FIELDS {
                    let mine_changed = b.as_ref().is_none_or(|b| b.get(field) != m.get(field));
                    if POLICIES.of(field).logs_conflicts() && mine_changed && r.get(field) != m.get(field) {
                        expected.push(Conflict::Field {
                            field: field.to_owned(),
                            mine: m.get(field).cloned(),
                            kept: r.get(field).cloned(),
                        });
                    }
                }
                expected.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
                let mut logged = merged.conflicts.clone();
                logged.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
                prop_assert_eq!(logged, expected);
            }
            _ => prop_assert!(merged.conflicts.is_empty()),
        }
    }

    #[test]
    fn a_group_comes_whole_from_one_side(case in case()) {
        let merged = merge(&GROUPED, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, theirs) = effective(&case);
        let (Some(m), Some(t), Some(r)) = (live_fields(&mine), live_fields(&theirs), live_fields(&merged.state)) else {
            return Ok(());
        };
        let pick = |fields: &Map<String, Value>| GROUP.map(|field| fields.get(field).cloned());
        let (mg, tg, rg) = (pick(&m), pick(&t), pick(&r));
        prop_assert!(rg == mg || rg == tg, "{:?} is neither {:?} nor {:?}", rg, mg, tg);
        let bg = live_fields(&case.base).map(|b| pick(&b));
        if mg != tg && bg.as_ref() != Some(&mg) && bg.as_ref() != Some(&tg) {
            prop_assert_eq!(&rg, &tg, "both changed the group: the server's stays");
        }
        // Fields outside the group merge as without it.
        let plain = merge(&POLICIES, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let p = live_fields(&plain.state).unwrap();
        for field in FIELDS.iter().filter(|field| !GROUP.contains(field) && **field != "version") {
            prop_assert_eq!(r.get(*field), p.get(*field), "{}", field);
        }
    }

    #[test]
    fn every_value_this_device_loses_in_a_group_is_logged(case in case()) {
        let merged = merge(&GROUPED, case.base.as_ref(), case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        let (mine, _) = effective(&case);
        let (Some(State::Live(body)), Some(State::Live(result))) = (&mine, &merged.state) else {
            return Ok(());
        };
        let (m, r) = (body.fields(), result.fields());
        let b = live_fields(&case.base);
        let group_changed = b.as_ref().is_none_or(|b| GROUP.iter().any(|field| b.get(*field) != m.get(*field)));
        let mut expected = Vec::new();
        for field in FIELDS {
            let lost = if GROUP.contains(&field) {
                group_changed && r.get(field) != m.get(field)
            } else {
                let mine_changed = b.as_ref().is_none_or(|b| b.get(field) != m.get(field));
                POLICIES.of(field).logs_conflicts() && mine_changed && r.get(field) != m.get(field)
            };
            if lost {
                expected.push(Conflict::Field {
                    field: field.to_owned(),
                    mine: m.get(field).cloned(),
                    kept: r.get(field).cloned(),
                });
            }
        }
        expected.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        let mut logged = merged.conflicts.clone();
        logged.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        prop_assert_eq!(logged, expected);
    }

    #[test]
    fn a_restored_record_wins_above_the_servers_counter(case in case()) {
        let merged = merge_restored(&POLICIES, case.mine.as_ref(), case.theirs.as_ref()).unwrap();
        prop_assert!(merged.conflicts.is_empty());
        match (&case.mine, &case.theirs) {
            (None, theirs) => prop_assert_eq!(&merged.state, theirs),
            (Some(State::Deleted), _) => prop_assert_eq!(merged.state, Some(State::Deleted)),
            (Some(State::Live(restored)), server) => {
                let r = live_fields(&merged.state).unwrap();
                let m = restored.fields();
                for field in FIELDS.iter().filter(|field| !matches!(POLICIES.of(field), Policy::Version | Policy::Latest)) {
                    prop_assert_eq!(r.get(*field), m.get(*field), "{}", field);
                }
                prop_assert!(version_of(&r) >= version_of(&m));
                if let Some(s) = live_fields(server) {
                    prop_assert!(version_of(&r) >= version_of(&s));
                    if content(&r) != content(&s) {
                        prop_assert!(version_of(&r) > version_of(&s));
                    }
                }
            }
        }
    }

    #[test]
    fn the_later_value_does_not_depend_on_the_side(
        a in prop::option::of(any_value()),
        b in prop::option::of(any_value()),
    ) {
        prop_assert_eq!(later(a.as_ref(), b.as_ref()), later(b.as_ref(), a.as_ref()));
    }

    #[test]
    fn canonical_text_reads_back_to_itself(value in any_value()) {
        let text = canonical::to_string(&value);
        let reread = canonical::parse(&text).unwrap();
        prop_assert_eq!(&reread, &value);
        prop_assert_eq!(canonical::to_string(&reread), text.clone());
        prop_assert!(canonical::is_canonical(&text));
        // serde_json's compact text of the same value canonicalizes alike.
        prop_assert_eq!(canonical::canonicalize(&serde_json::to_string_pretty(&value).unwrap()).unwrap(), text);
    }

    #[test]
    fn strings_escape_as_serde_json_escapes_them(text in any::<String>()) {
        prop_assert_eq!(canonical::to_string(&Value::String(text.clone())), serde_json::to_string(&text).unwrap());
    }

    #[test]
    fn a_body_has_one_text_whatever_the_insertion_order(entries in prop::collection::vec(("[a-z가-힣]{0,4}", any_value()), 0..8)) {
        let forward: Map<String, Value> = entries.iter().cloned().collect();
        let mut backward = Map::new();
        for (key, value) in forward.iter().rev() {
            backward.insert(key.clone(), value.clone());
        }
        let body = Body::new(&forward).unwrap();
        prop_assert_eq!(&Body::new(&backward).unwrap(), &body);
        prop_assert_eq!(serde_json::to_string(&body).unwrap(), body.as_str());
        prop_assert_eq!(Body::parse(body.as_str()).unwrap(), body);
    }

    #[test]
    fn keys_read_back_from_their_text(parts in prop::collection::vec(any::<String>().prop_map(|part| part.chars().take(40).collect::<String>()), 1..=8)) {
        let key = RecordKey::new(parts.clone()).unwrap();
        prop_assert_eq!(key.parts(), parts);
        prop_assert_eq!(RecordKey::parse(key.as_str()).unwrap(), key);
    }

    #[test]
    fn the_digest_is_order_free(keys in prop::collection::btree_set("[a-z]{1,6}", 0..12), cut in 0_usize..12) {
        let kind = RecordType::new("note").unwrap();
        let records: Vec<Record> = keys.iter().enumerate().map(|(index, key)| {
            let state = if index % 3 == 0 { State::Deleted } else { State::Live(Body::from_value(&json!({"key": key})).unwrap()) };
            Record::new(kind.clone(), RecordKey::new([key.as_str()]).unwrap(), state)
        }).collect();
        let digest = Digest::of(&records);
        let mut rotated = records.clone();
        rotated.rotate_left(cut.min(records.len()));
        prop_assert_eq!(Digest::of(&rotated), digest);
        // Taking a record out and putting it back.
        let mut toggled = digest;
        if let Some(record) = records.get(cut) {
            toggled.toggle(&record.hash());
            prop_assert_ne!(toggled, digest);
            toggled.toggle(&record.hash());
        }
        prop_assert_eq!(toggled, digest);
    }

    #[test]
    fn pairing_codes_read_back_however_typed(bits in any::<u64>()) {
        let code = PairingCode::from_bits(bits);
        prop_assert_eq!(&PairingCode::parse(&code.grouped().to_lowercase()).unwrap(), &code);
        prop_assert_eq!(&PairingCode::parse(code.as_str()).unwrap(), &code);
    }
}

fn any_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |float| float.is_finite())
            .prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        prop::sample::select(vec![
            "2026-11-24T08:00:00Z",
            "2026-11-24T08:00:00.5Z",
            "2026-11-24T17:00:00+09:00"
        ])
        .prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-zA-Z0-9_가]{0,3}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}
