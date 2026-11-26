//! Schema 54: 학생식당 식단's two switches start off, a profile at 53
//! upgrades with them off and everything else kept, a failed 054 leaves 53
//! as it was, a newer schema is refused untouched, a backup carries the
//! switches and the weeks read, a read replaces its weeks and drops old ones,
//! and the weeks and dishes are selected by range.
use rusqlite::Connection;
use std::path::Path;

use super::{NewCafeteriaItem, NewCafeteriaWeek};
use crate::extensions::{CAMPUS, PLANNER};
use crate::storage::campus::{CampusSettings, NewEvent};
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA,
    UNDO_DEVICE_SYNC, UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};

const ON: CampusSettings = CampusSettings {
    academic_calendar: false,
    dorm_menu: true,
    cafeteria_menu: true,
    cafeteria_daily: true,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn item(day: &str, corner: &'static str, menu: &'static str) -> NewCafeteriaItem<'static> {
    NewCafeteriaItem {
        day: day.into(),
        corner,
        menu,
    }
}
fn week(monday: &str, items: Vec<NewCafeteriaItem<'static>>) -> NewCafeteriaWeek<'static> {
    NewCafeteriaWeek {
        monday: monday.into(),
        origin: "· 쌀 : 국내산",
        items,
        skipped: 0,
    }
}
/// The days of a range that have dishes, with their corners in order.
fn dishes(store: &Store, from: &str, to: &str) -> Vec<String> {
    store
        .campus_cafeteria(from, to)
        .unwrap()
        .1
        .into_iter()
        .map(|item| format!("{} {} {}", item.day, item.corner, item.menu))
        .collect()
}
fn mondays(store: &Store, from: &str, to: &str) -> Vec<String> {
    store
        .campus_cafeteria(from, to)
        .unwrap()
        .0
        .into_iter()
        .map(|week| week.monday)
        .collect()
}
/// A profile with 생활 정보 and the planner on, 학사 일정 off and a year read.
fn profile(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.set_enabled(CAMPUS, true).unwrap();
    store.set_enabled(PLANNER, true).unwrap();
    store
        .campus_save_settings(&CampusSettings {
            academic_calendar: false,
            dorm_menu: true,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    store
        .campus_save_calendar(
            2031,
            &[NewEvent {
                start_day: "2031-03-04".into(),
                end_day: "2031-03-04".into(),
                title: "개강",
            }],
            0,
            &[2031],
        )
        .unwrap();
    store
}
fn schema_fifty_three(path: &Path) {
    let store = profile(path);
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}PRAGMA user_version=53;"
        ))
        .unwrap();
}
fn kept(store: &Store) {
    assert!(store.enabled(CAMPUS).unwrap());
    assert!(store.enabled(PLANNER).unwrap());
    let settings = store.campus_settings().unwrap();
    assert!(!settings.academic_calendar && settings.dorm_menu);
    assert_eq!(store.campus_calendar_years().unwrap()[0].year, 2031);
}

#[test]
fn the_switches_start_off_and_save_with_the_others() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    let settings = store.campus_settings().unwrap();
    assert!(
        !settings.cafeteria_menu && !settings.cafeteria_daily,
        "off until turned on"
    );
    assert_eq!(store.campus_cafeteria_state().unwrap(), (None, None));
    assert_eq!(store.campus_cafeteria_weeks().unwrap(), []);
    store.campus_save_settings(&ON).unwrap();
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.campus_settings().unwrap(),
        ON,
        "survives a restart"
    );
    reopened
        .campus_cafeteria_save(
            &[week(
                "2031-03-03",
                vec![item("2031-03-03", "일품", "비빔밥")],
            )],
            false,
            "2031-03-03",
        )
        .unwrap();
    for sql in [
        "UPDATE campus_settings SET cafeteria_menu=2 WHERE id=1",
        "UPDATE campus_settings SET cafeteria_daily=-1 WHERE id=1",
        "INSERT INTO campus_cafeteria_state(id) VALUES(2)",
        "UPDATE campus_cafeteria_state SET result='maybe' WHERE id=1",
        "UPDATE campus_cafeteria_state SET automatic=2 WHERE id=1",
        "UPDATE campus_cafeteria_state SET daily_on='2031-3-3' WHERE id=1",
        "INSERT INTO campus_cafeteria_weeks(monday,fetched_at) VALUES('2031-3-10','x')",
        "INSERT INTO campus_cafeteria_weeks(monday,fetched_at,origin) VALUES('2031-03-10','x',printf('%.4001c','x'))",
        "INSERT INTO campus_cafeteria_weeks(monday,fetched_at,skipped) VALUES('2031-03-10','x',-1)",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-10','2031-03-10',0,'일품','x')",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-03','2031-03-02',1,'일품','x')",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-03','2031-03-03',0,'일품','x')",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-03','2031-03-04',-1,'일품','x')",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-03','2031-03-04',0,'일품','')",
        "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu) VALUES('2031-03-03','2031-03-04',0,printf('%.41c','x'),'x')",
    ] {
        assert!(reopened.connection.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn schema_fifty_three_upgrades_with_the_switches_off_and_everything_kept() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_three(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 53);
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM pragma_table_info('campus_settings') WHERE name LIKE 'cafeteria%'"
            ),
            0
        );
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    let settings = store.campus_settings().unwrap();
    assert!(!settings.cafeteria_menu && !settings.cafeteria_daily);
    assert_eq!(store.campus_cafeteria_state().unwrap(), (None, None));
    kept(&store);
}

#[test]
fn a_failed_fifty_four_keeps_schema_fifty_three() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_three(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE campus_cafeteria_state(sentinel TEXT);
             INSERT INTO campus_cafeteria_state VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 53);
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM pragma_table_info('campus_settings') WHERE name LIKE 'cafeteria%'"
            ),
            0,
            "the new columns rolled back"
        );
        for table in ["campus_cafeteria_weeks", "campus_cafeteria_items"] {
            assert_eq!(
                number(
                    &connection,
                    &format!("SELECT COUNT(*) FROM sqlite_master WHERE name='{table}'")
                ),
                0,
                "{table}"
            );
        }
        assert_eq!(
            connection
                .query_row("SELECT sentinel FROM campus_cafeteria_state", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("DROP TABLE campus_cafeteria_state;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    kept(&store);
}

#[test]
fn a_schema_after_fifty_four_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = profile(&path);
    store.campus_save_settings(&ON).unwrap();
    drop(store);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(number(&connection, "PRAGMA user_version"), newer);
    assert_eq!(
        number(
            &connection,
            "SELECT cafeteria_daily FROM campus_settings WHERE id=1"
        ),
        1
    );
}

#[test]
fn a_backup_carries_the_switches_and_the_weeks_read() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    store.set_enabled(CAMPUS, true).unwrap();
    store.campus_save_settings(&ON).unwrap();
    store
        .campus_cafeteria_save(
            &[
                week(
                    "2031-03-03",
                    vec![
                        item("2031-03-03", "천원의아침밥", "미역국\n배추김치"),
                        item("2031-03-03", "우정한식", "쌀밥\n된장찌개"),
                    ],
                ),
                NewCafeteriaWeek {
                    skipped: 2,
                    ..week("2031-03-10", vec![])
                },
            ],
            true,
            "2031-03-04",
        )
        .unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(restored.campus_settings().unwrap(), ON);
    let weeks: Vec<_> = restored
        .campus_cafeteria_weeks()
        .unwrap()
        .into_iter()
        .map(|week| (week.monday, week.days, week.items, week.skipped))
        .collect();
    assert_eq!(
        weeks,
        [
            ("2031-03-10".into(), 0, 0, 2),
            ("2031-03-03".into(), 1, 2, 0)
        ]
    );
    assert_eq!(
        dishes(&restored, "2031-03-03", "2031-03-03"),
        [
            "2031-03-03 천원의아침밥 미역국\n배추김치",
            "2031-03-03 우정한식 쌀밥\n된장찌개"
        ]
    );
    let (last, daily_on) = restored.campus_cafeteria_state().unwrap();
    assert_eq!(daily_on.as_deref(), Some("2031-03-04"));
    assert!(last.unwrap().automatic);
}

#[test]
fn a_read_replaces_its_weeks_drops_old_ones_and_records_the_day() {
    let (_directory, store) = temp_store();
    store
        .campus_cafeteria_save(
            &[
                week("2030-12-30", vec![item("2030-12-30", "일품", "짜장면")]),
                week("2031-01-06", vec![item("2031-01-06", "일품", "짬뽕")]),
            ],
            false,
            "2031-01-07",
        )
        .unwrap();
    store
        .campus_cafeteria_save(
            &[week(
                "2031-03-03",
                vec![
                    item("2031-03-03", "일품", "비빔밥"),
                    item("2031-03-03", "라면", "라면"),
                    item("2031-03-05", "일품", "덮밥"),
                ],
            )],
            false,
            "2031-03-03",
        )
        .unwrap();
    // 2030-12-30 is nine weeks before 2031-03-03; 2031-01-06, eight, stays.
    assert_eq!(
        mondays(&store, "2030-12-24", "2031-01-12"),
        ["2031-01-06"],
        "old weeks dropped"
    );
    assert_eq!(
        dishes(&store, "2030-12-30", "2030-12-30"),
        Vec::<String>::new()
    );
    assert_eq!(
        dishes(&store, "2031-01-06", "2031-01-06"),
        ["2031-01-06 일품 짬뽕"]
    );
    // Reading the week again replaces its dishes; a day without any had no menu.
    store
        .campus_cafeteria_save(
            &[week("2031-03-03", vec![item("2031-03-04", "일품", "김밥")])],
            false,
            "2031-03-04",
        )
        .unwrap();
    assert_eq!(
        dishes(&store, "2031-03-03", "2031-03-09"),
        ["2031-03-04 일품 김밥"]
    );
    let (last, daily_on) = store.campus_cafeteria_state().unwrap();
    let last = last.unwrap();
    assert_eq!(
        (last.result.as_str(), last.automatic, last.error),
        ("ok", false, None)
    );
    assert_eq!(
        daily_on.as_deref(),
        Some("2031-03-04"),
        "a received menu counts for the day"
    );
    // A failure the person started keeps the day and every row.
    store
        .campus_cafeteria_failed("학교 서버 응답 시간이 초과되었습니다.", false, "2031-03-05")
        .unwrap();
    let (last, daily_on) = store.campus_cafeteria_state().unwrap();
    let last = last.unwrap();
    assert_eq!((last.result.as_str(), last.automatic), ("failed", false));
    assert_eq!(
        last.error.as_deref(),
        Some("학교 서버 응답 시간이 초과되었습니다.")
    );
    assert_eq!(daily_on.as_deref(), Some("2031-03-04"));
    assert_eq!(dishes(&store, "2031-03-03", "2031-03-09").len(), 1);
    // An automatic failure marks the day tried.
    store
        .campus_cafeteria_failed("학교 서버 응답 시간이 초과되었습니다.", true, "2031-03-05")
        .unwrap();
    let (last, daily_on) = store.campus_cafeteria_state().unwrap();
    assert!(last.unwrap().automatic);
    assert_eq!(daily_on.as_deref(), Some("2031-03-05"));
    assert_eq!(dishes(&store, "2031-03-03", "2031-03-09").len(), 1);
}

#[test]
fn weeks_and_dishes_are_selected_by_a_bounded_range() {
    let (_directory, store) = temp_store();
    store
        .campus_cafeteria_save(
            &[
                week(
                    "2031-03-03",
                    vec![
                        item("2031-03-03", "천원의아침밥", "미역국"),
                        item("2031-03-03", "우정한식", "된장찌개"),
                        item("2031-03-07", "우정한식", "카레"),
                    ],
                ),
                week("2031-03-10", vec![]),
            ],
            false,
            "2031-03-03",
        )
        .unwrap();
    // A week touches every day from its Monday to its Sunday.
    assert_eq!(mondays(&store, "2031-03-09", "2031-03-09"), ["2031-03-03"]);
    assert_eq!(
        mondays(&store, "2031-03-09", "2031-03-10"),
        ["2031-03-03", "2031-03-10"]
    );
    assert_eq!(
        mondays(&store, "2031-03-17", "2031-03-31"),
        Vec::<String>::new()
    );
    assert_eq!(
        dishes(&store, "2031-03-03", "2031-03-16"),
        [
            "2031-03-03 천원의아침밥 미역국",
            "2031-03-03 우정한식 된장찌개",
            "2031-03-07 우정한식 카레"
        ]
    );
    let (weeks, _) = store.campus_cafeteria("2031-03-03", "2031-03-03").unwrap();
    assert_eq!(weeks[0].origin, "· 쌀 : 국내산");
    assert_eq!(
        dishes(&store, "2031-01-01", "2031-03-04").len(),
        2,
        "62 days"
    );
    for (from, to) in [
        ("2031-01-01", "2031-03-05"),
        ("2031-03-04", "2031-03-03"),
        ("2031-3-3", "2031-03-07"),
        ("", "2031-03-07"),
    ] {
        assert_eq!(
            store.campus_cafeteria(from, to).unwrap_err(),
            "달력 범위를 확인해 주세요.",
            "{from} {to}"
        );
    }
}
