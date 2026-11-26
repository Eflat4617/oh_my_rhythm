use serde_json::{Value, json};

use super::*;

fn live(value: Value) -> State {
    State::Live(Body::from_value(&value).unwrap())
}

fn fields(state: &Option<State>) -> Value {
    match state {
        Some(State::Live(body)) => Value::Object(body.fields()),
        Some(State::Deleted) => json!("deleted"),
        None => json!("absent"),
    }
}

const P: Policies<'static> = Policies::CONVENTIONAL;

fn three(base: Value, mine: Value, theirs: Value) -> Merged {
    merge(
        &P,
        Some(&live(base)),
        Some(&live(mine)),
        Some(&live(theirs)),
    )
    .unwrap()
}

#[test]
fn an_unchanged_side_gives_way() {
    let base = live(json!({"title": "a", "version": 1}));
    let changed = live(json!({"title": "b", "version": 2}));
    for (mine, theirs, expected) in [
        (&base, &changed, &changed),
        (&changed, &base, &changed),
        (&changed, &changed, &changed),
        (&base, &base, &base),
    ] {
        let merged = merge(&P, Some(&base), Some(mine), Some(theirs)).unwrap();
        assert_eq!(merged.state.as_ref(), Some(expected));
        assert!(merged.conflicts.is_empty());
    }
    // A record new on one side only.
    let merged = merge(&P, None, Some(&changed), None).unwrap();
    assert_eq!(merged.state, Some(changed.clone()));
    let merged = merge(&P, None, None, Some(&changed)).unwrap();
    assert_eq!(merged.state, Some(changed.clone()));
    assert_eq!(merge(&P, None, None, None).unwrap().state, None);
    // The server lacking a record the shadow has reads as unchanged.
    let merged = merge(&P, Some(&base), Some(&changed), None).unwrap();
    assert_eq!(merged.state, Some(changed));
}

#[test]
fn different_fields_both_survive() {
    let merged = three(
        json!({"title": "a", "note": "x", "updated_at": 10}),
        json!({"title": "b", "note": "x", "updated_at": 30}),
        json!({"title": "a", "note": "y", "updated_at": 20}),
    );
    assert_eq!(
        fields(&merged.state),
        json!({"title": "b", "note": "y", "updated_at": 30})
    );
    assert!(merged.conflicts.is_empty());
}

#[test]
fn the_same_field_keeps_the_servers_value_and_logs_mine() {
    let merged = three(
        json!({"title": "a", "done": false}),
        json!({"title": "mine", "done": true}),
        json!({"title": "theirs", "done": true}),
    );
    assert_eq!(
        fields(&merged.state),
        json!({"title": "theirs", "done": true})
    );
    assert_eq!(
        merged.conflicts,
        [Conflict::Field {
            field: "title".into(),
            mine: Some(json!("mine")),
            kept: Some(json!("theirs"))
        }]
    );
    // Removing a field is a change too; absent is logged as None.
    let merged = three(
        json!({"a": 1, "b": 1}),
        json!({"b": 2}),
        json!({"a": 2, "b": 1}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 2, "b": 2}));
    assert_eq!(
        merged.conflicts,
        [Conflict::Field {
            field: "a".into(),
            mine: None,
            kept: Some(json!(2))
        }]
    );
    // JSON values are one value: their insides do not merge.
    let merged = three(
        json!({"rule": {"days": [1], "hours": 2}}),
        json!({"rule": {"days": [1, 2], "hours": 2}}),
        json!({"rule": {"days": [1], "hours": 3}}),
    );
    assert_eq!(
        fields(&merged.state),
        json!({"rule": {"days": [1], "hours": 3}})
    );
    assert_eq!(merged.conflicts.len(), 1);
}

#[test]
fn times_and_counters_are_never_conflicts() {
    let merged = three(
        json!({"id": "i", "created_at": 1, "updated_at": 5, "deleted_at": null, "read_at": null, "version": 1}),
        json!({"id": "i2", "created_at": 2, "updated_at": 9, "deleted_at": 7, "read_at": 3, "version": 2}),
        json!({"id": "i3", "created_at": 3, "updated_at": 8, "deleted_at": 6, "read_at": null, "version": 2}),
    );
    assert_eq!(
        fields(&merged.state),
        // Immutable and set-once times keep the server's; a set time beats
        // an unset one; the later update time stays; the counter steps past
        // both sides, whose contents differ from the merge.
        json!({"id": "i3", "created_at": 3, "updated_at": 9, "deleted_at": 6, "read_at": 3, "version": 3})
    );
    assert!(merged.conflicts.is_empty());
}

#[test]
fn the_counter_ends_above_every_counter_of_other_content() {
    // Both bumped 4 → 5 with different edits: 6, so a candidate prepared
    // against either 5 is refused.
    let merged = three(
        json!({"a": 0, "b": 0, "version": 4}),
        json!({"a": 1, "b": 0, "version": 5}),
        json!({"a": 0, "b": 1, "version": 5}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 1, "b": 1, "version": 6}));
    // The merge is the server's content at a higher counter than mine: the
    // server's counter stays.
    let merged = three(
        json!({"a": 0, "version": 4}),
        json!({"a": 1, "version": 5}),
        json!({"a": 2, "version": 7}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 2, "version": 7}));
    assert_eq!(merged.conflicts.len(), 1);
    // The same content at a lower counter than mine: above mine.
    let merged = three(
        json!({"a": 0, "version": 4}),
        json!({"a": 1, "version": 8}),
        json!({"a": 2, "version": 5}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 2, "version": 9}));
    // Both made the same edit at different counters: the larger stays.
    let merged = three(
        json!({"a": 0, "version": 4}),
        json!({"a": 1, "version": 6}),
        json!({"a": 1, "version": 5}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 1, "version": 6}));
    // A record-specific counter name, listed.
    let policies = Policies::new(&[("seq", Policy::Version), ("version", Policy::Value)]);
    let merged = merge(
        &policies,
        Some(&live(json!({"a": 0, "seq": 1}))),
        Some(&live(json!({"a": 1, "seq": 2}))),
        Some(&live(json!({"a": 2, "seq": 2}))),
    )
    .unwrap();
    assert_eq!(fields(&merged.state), json!({"a": 2, "seq": 3}));
}

#[test]
fn a_counter_only_one_side_has_still_steps() {
    let merged = three(
        json!({"a": 0}),
        json!({"a": 1, "version": 3}),
        json!({"a": 2}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 2, "version": 4}));
    let merged = three(
        json!({"a": 0, "version": "x"}),
        json!({"a": 1, "version": "y"}),
        json!({"a": 2, "version": "z"}),
    );
    assert_eq!(fields(&merged.state), json!({"a": 2, "version": "z"}));
}

#[test]
fn a_tombstone_beats_a_change_and_logs_mine() {
    let base = live(json!({"title": "a"}));
    let edited = live(json!({"title": "b"}));
    // The server deleted what this device edited.
    let merged = merge(&P, Some(&base), Some(&edited), Some(&State::Deleted)).unwrap();
    assert_eq!(merged.state, Some(State::Deleted));
    assert_eq!(
        merged.conflicts,
        [Conflict::Deleted {
            mine: edited.body().unwrap().clone()
        }]
    );
    // This device deleted (its row is gone) what the server edited.
    let merged = merge(&P, Some(&base), None, Some(&edited)).unwrap();
    assert_eq!(merged.state, Some(State::Deleted));
    assert!(merged.conflicts.is_empty());
    // Deleted on both sides.
    let merged = merge(&P, Some(&base), None, Some(&State::Deleted)).unwrap();
    assert_eq!(merged.state, Some(State::Deleted));
    // A record made again after both saw the deletion is a change, not a
    // resurrection.
    let merged = merge(
        &P,
        Some(&State::Deleted),
        Some(&edited),
        Some(&State::Deleted),
    )
    .unwrap();
    assert_eq!(merged.state, Some(edited.clone()));
    let merged = merge(&P, Some(&State::Deleted), None, Some(&edited)).unwrap();
    assert_eq!(merged.state, Some(edited));
}

#[test]
fn soft_deletion_is_a_field() {
    // Mine edited the title, theirs soft-deleted: both kept.
    let merged = three(
        json!({"title": "a", "deleted_at": null}),
        json!({"title": "b", "deleted_at": null}),
        json!({"title": "a", "deleted_at": 5}),
    );
    assert_eq!(
        fields(&merged.state),
        json!({"title": "b", "deleted_at": 5})
    );
    assert!(merged.conflicts.is_empty());
}

#[test]
fn both_made_after_a_shared_base_of_nothing_merge_without_one() {
    let base = live(json!({"x": 0}));
    let merged = merge(
        &P,
        Some(&State::Deleted),
        Some(&live(json!({"a": 1, "b": 1}))),
        Some(&live(json!({"a": 2, "b": 1}))),
    )
    .unwrap();
    assert_eq!(fields(&merged.state), json!({"a": 2, "b": 1}));
    assert_eq!(merged.conflicts.len(), 1);
    // A base field both sides dropped stays dropped.
    let merged = merge(
        &P,
        Some(&base),
        Some(&live(json!({"a": 1}))),
        Some(&live(json!({"b": 1}))),
    )
    .unwrap();
    assert_eq!(fields(&merged.state), json!({"a": 1, "b": 1}));
}

#[test]
fn first_enable_keeps_both_sides_and_prefers_the_server() {
    let mine = live(
        json!({"theme": "dark", "clock": "24", "saved_at": "2026-11-01T00:00:00Z", "version": 3}),
    );
    let theirs = live(json!({"theme": "light", "clock": "24", "saved_at": null, "version": 3}));
    let merged = merge_first(&P, Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(
        fields(&merged.state),
        json!({"theme": "light", "clock": "24", "saved_at": "2026-11-01T00:00:00Z", "version": 4})
    );
    assert_eq!(
        merged.conflicts,
        [Conflict::Field {
            field: "theme".into(),
            mine: Some(json!("dark")),
            kept: Some(json!("light"))
        }]
    );
    assert_eq!(
        merge_first(&P, Some(&mine), None).unwrap().state,
        Some(mine.clone())
    );
    assert_eq!(
        merge_first(&P, None, Some(&theirs)).unwrap().state,
        Some(theirs)
    );
    let merged = merge_first(&P, Some(&mine), Some(&State::Deleted)).unwrap();
    assert_eq!(merged.state, Some(State::Deleted));
    assert_eq!(merged.conflicts.len(), 1);
}

#[test]
fn a_restored_record_wins_and_comes_back() {
    let restored = live(json!({"title": "old", "deleted_at": null, "updated_at": 1, "version": 2}));
    let server = live(json!({"title": "new", "deleted_at": 9, "updated_at": 8, "version": 5}));
    let merged = merge_restored(&P, Some(&restored), Some(&server)).unwrap();
    assert_eq!(
        fields(&merged.state),
        json!({"title": "old", "deleted_at": null, "updated_at": 8, "version": 6})
    );
    assert!(merged.conflicts.is_empty());
    assert_eq!(
        merge_restored(&P, Some(&restored), Some(&State::Deleted))
            .unwrap()
            .state,
        Some(restored.clone())
    );
    assert_eq!(
        merge_restored(&P, None, Some(&server)).unwrap().state,
        Some(server.clone())
    );
    assert_eq!(
        merge_restored(&P, None, Some(&State::Deleted))
            .unwrap()
            .state,
        Some(State::Deleted)
    );
    assert_eq!(
        merge_restored(&P, Some(&restored), None).unwrap().state,
        Some(restored.clone())
    );
    assert_eq!(
        merge_restored(&P, Some(&restored), Some(&restored))
            .unwrap()
            .state,
        Some(restored)
    );
}

#[test]
fn a_merged_body_over_the_limit_is_an_error() {
    let half = "x".repeat(crate::record::MAX_BODY_BYTES / 2);
    // Each side fits; the merge would not.
    let error = merge(
        &P,
        Some(&live(json!({"a": "", "b": ""}))),
        Some(&live(json!({"a": half, "b": ""}))),
        Some(&live(json!({"a": "", "b": half}))),
    )
    .unwrap_err();
    assert!(matches!(error, Error::BodyTooLarge { .. }), "{error:?}");
}

#[test]
fn differs_from_tells_what_to_write_and_push() {
    let base = live(json!({"a": 0, "b": 0}));
    let mine = live(json!({"a": 1, "b": 0}));
    let theirs = live(json!({"a": 0, "b": 1}));
    let merged = merge(&P, Some(&base), Some(&mine), Some(&theirs)).unwrap();
    assert!(merged.differs_from(Some(&mine)));
    assert!(merged.differs_from(Some(&theirs)));
    let merged = merge(&P, Some(&base), Some(&base), Some(&theirs)).unwrap();
    assert!(merged.differs_from(Some(&base)));
    assert!(!merged.differs_from(Some(&theirs)));
}

/// A focus session's state and end, which its row's CHECK ties together.
const SESSION: Policies<'static> = Policies::CONVENTIONAL.with_groups(&[&["state", "ended_at"]]);

#[test]
fn a_group_both_sides_changed_takes_the_servers_values_together() {
    // This device completed the session while the server's paused it: one
    // field at a time the merge would make a paused session with an end.
    let base = live(json!({"state": "active", "ended_at": null, "note": "a", "version": 3}));
    let mine = live(
        json!({"state": "completed", "ended_at": "2026-11-24T10:00:00Z", "note": "a", "version": 4}),
    );
    let theirs = live(json!({"state": "paused", "ended_at": null, "note": "b", "version": 4}));
    let one_by_one = merge(&P, Some(&base), Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(
        fields(&one_by_one.state)["ended_at"],
        json!("2026-11-24T10:00:00Z")
    );
    assert_eq!(fields(&one_by_one.state)["state"], json!("paused"));

    let merged = merge(&SESSION, Some(&base), Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(
        fields(&merged.state),
        json!({"state": "paused", "ended_at": null, "note": "b", "version": 5})
    );
    assert_eq!(
        merged.conflicts,
        [
            Conflict::Field {
                field: "ended_at".into(),
                mine: Some(json!("2026-11-24T10:00:00Z")),
                kept: Some(Value::Null),
            },
            Conflict::Field {
                field: "state".into(),
                mine: Some(json!("completed")),
                kept: Some(json!("paused")),
            },
        ]
    );
}

#[test]
fn a_group_one_side_changed_takes_that_sides_values() {
    let base = live(json!({"state": "active", "ended_at": null, "note": "a"}));
    let completed =
        live(json!({"state": "completed", "ended_at": "2026-11-24T10:00:00Z", "note": "a"}));
    let noted = live(json!({"state": "active", "ended_at": null, "note": "b"}));
    for (mine, theirs) in [(&completed, &noted), (&noted, &completed)] {
        let merged = merge(&SESSION, Some(&base), Some(mine), Some(theirs)).unwrap();
        assert_eq!(
            fields(&merged.state),
            json!({"state": "completed", "ended_at": "2026-11-24T10:00:00Z", "note": "b"})
        );
        assert!(merged.conflicts.is_empty());
    }
    // Both made the same change: nothing lost.
    let merged = merge(&SESSION, Some(&base), Some(&completed), Some(&completed)).unwrap();
    assert_eq!(merged.state, Some(completed.clone()));
    assert!(merged.conflicts.is_empty());
}

#[test]
fn a_group_with_no_base_and_a_restore_take_one_side_whole() {
    let mine = live(json!({"state": "completed", "ended_at": "2026-11-24T10:00:00Z"}));
    let theirs = live(json!({"state": "paused", "ended_at": null}));
    // A first enable keeps the server's group and logs this device's.
    let merged = merge_first(&SESSION, Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(merged.state, Some(theirs.clone()));
    assert_eq!(merged.conflicts.len(), 2);
    // A restore keeps the restored group and logs nothing.
    let merged = merge_restored(&SESSION, Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(merged.state, Some(mine));
    assert!(merged.conflicts.is_empty());
}

#[test]
fn a_group_overrides_its_fields_own_policies_but_never_a_counter() {
    // settled_at alone is SetOnce and would keep this device's set time;
    // in the group it goes with the server's state.
    const SPEND: Policies<'static> =
        Policies::CONVENTIONAL.with_groups(&[&["state", "settled_at", "version"]]);
    let base = live(json!({"state": "reserved", "settled_at": null, "version": 1}));
    let mine =
        live(json!({"state": "settled", "settled_at": "2026-11-24T10:00:00Z", "version": 2}));
    let theirs =
        live(json!({"state": "released", "settled_at": "2026-11-24T09:00:00Z", "version": 2}));
    let merged = merge(&SPEND, Some(&base), Some(&mine), Some(&theirs)).unwrap();
    assert_eq!(
        fields(&merged.state),
        json!({"state": "released", "settled_at": "2026-11-24T09:00:00Z", "version": 3})
    );
    assert_eq!(merged.conflicts.len(), 2);
}
