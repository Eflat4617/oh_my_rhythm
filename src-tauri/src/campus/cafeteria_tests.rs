//! The 학생식당 menu over the synthetic answers in `fixtures/` (the shape
//! seen on 2026-11-24) and hand-made edge cases.
use super::*;

const WEEK: &str = include_str!("fixtures/cafeteria-week.json");
const NEXT_WEEK: &str = include_str!("fixtures/cafeteria-next-week.json");
const HOLIDAY: &str = include_str!("fixtures/cafeteria-holiday.json");

fn day(value: &str) -> NaiveDate {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
}
/// An answer with the given entries (`menuList`'s JSON).
fn answer(entries: &str) -> String {
    format!(
        r#"{{"statusCode":200,"responseMessage":"GET LIST SUCCESS","data":{{"pkId":1,"origin":"· 쌀 : 국내산<br>","menuList":[{entries}]}}}}"#
    )
}
fn entry(date: &str, corners: &[(&str, &str)]) -> String {
    let corners: Vec<String> = corners
        .iter()
        .map(|(category, menu)| {
            serde_json::json!({"pkId": null, "category": category, "menu": menu}).to_string()
        })
        .collect();
    format!(
        r#"{{"menuDate":"{date}","menuInfo":[{}]}}"#,
        corners.join(",")
    )
}

#[test]
fn a_week_keeps_every_corner_in_order_and_drops_the_no_dish_mark() {
    let week = parse(WEEK.as_bytes(), day("2031-03-03")).unwrap();
    assert_eq!(week.monday, day("2031-03-03"));
    assert_eq!(week.skipped, 0);
    // Five corners a day; Friday's 일품 is the one-character `*`.
    assert_eq!(week.items.len(), 24);
    let corners: Vec<&str> = week
        .items
        .iter()
        .filter(|item| item.day == day("2031-03-03"))
        .map(|item| item.corner.as_str())
        .collect();
    assert_eq!(
        corners,
        ["천원의아침밥", "돈가스", "일품", "라면", "우정한식"]
    );
    let friday: Vec<&str> = week
        .items
        .iter()
        .filter(|item| item.day == day("2031-03-07"))
        .map(|item| item.corner.as_str())
        .collect();
    assert_eq!(friday, ["천원의아침밥", "돈가스", "라면", "우정한식"]);
    assert_eq!(
        week.items[0].menu,
        "참치김치찌개\n계란말이*케첩\n콩나물무침(O)\n배추김치"
    );
    // A raw ampersand stays text.
    assert_eq!(
        week.items[4].menu,
        "쌀밥\n순두부찌개\n닭갈비볶음\n시금치나물(O)\n양상추샐러드&드레싱\n깍두기"
    );
    assert_eq!(
        week.items[1].menu,
        "(기본) 등심돈까스 / 치즈돈까스 / 고구마돈까스"
    );
    // The origin note loses its markup and keeps its lines.
    let origin: Vec<&str> = week.origin.lines().collect();
    assert_eq!(origin.first(), Some(&"· 쌀 : 국내산"));
    assert_eq!(
        origin.last(),
        Some(&"*(O)는 고기·해산물·유제품·달걀이 없는 음식입니다.")
    );
    assert!(!week.origin.contains('<'));
}

#[test]
fn a_week_not_posted_yet_and_holidays_have_no_dishes_on_those_days() {
    let next = parse(NEXT_WEEK.as_bytes(), day("2031-03-10")).unwrap();
    assert_eq!(next.items, []);
    assert!(!next.origin.is_empty());
    let holiday = parse(HOLIDAY.as_bytes(), day("2031-09-29")).unwrap();
    let days: HashSet<NaiveDate> = holiday.items.iter().map(|item| item.day).collect();
    assert_eq!(
        days,
        HashSet::from([day("2031-09-29"), day("2031-09-30"), day("2031-10-01")])
    );
    assert_eq!(holiday.items.len(), 15);
    assert_eq!(holiday.items[0].corner, "천원의 아침밥");
}

#[test]
fn markup_in_a_menu_becomes_lines_of_text() {
    let body = answer(&entry(
        "2031.03.04",
        &[
            (
                "<b>일품</b>",
                "김밥<br>라면&amp;떡<script>alert(1)</script>",
            ),
            ("우정\n한식", "<p>  쌀밥 </p><p>된장\t찌개</p>\r\n\n"),
            ("", "샐러드"),
            ("라면", " * "),
            ("돈가스", "<br>"),
        ],
    ));
    let week = parse(body.as_bytes(), day("2031-03-03")).unwrap();
    let items: Vec<(&str, &str)> = week
        .items
        .iter()
        .map(|item| (item.corner.as_str(), item.menu.as_str()))
        .collect();
    assert_eq!(
        items,
        [
            ("일품", "김밥\n라면&떡"),
            ("우정 한식", "쌀밥\n된장 찌개"),
            ("", "샐러드")
        ]
    );
    assert_eq!(week.origin, "· 쌀 : 국내산");
}

#[test]
fn entries_are_ordered_by_day_and_overlong_corners_are_skipped_and_counted() {
    let long_menu = "가".repeat(MAX_MENU_CHARS + 1);
    let long_name = "나".repeat(MAX_CORNER_CHARS + 1);
    let fits = "다".repeat(MAX_MENU_CHARS);
    let body = answer(
        &[
            entry("2031.03.05", &[("일품", "덮밥")]),
            entry(
                "2031.03.03",
                &[("일품", &long_menu), (&long_name, "국수"), ("라면", &fits)],
            ),
        ]
        .join(","),
    );
    let week = parse(body.as_bytes(), day("2031-03-03")).unwrap();
    assert_eq!(week.skipped, 2);
    let days: Vec<(NaiveDate, &str)> = week
        .items
        .iter()
        .map(|item| (item.day, item.corner.as_str()))
        .collect();
    assert_eq!(
        days,
        [(day("2031-03-03"), "라면"), (day("2031-03-05"), "일품")]
    );
}

#[test]
fn an_answer_off_its_form_or_week_is_refused() {
    let monday = day("2031-03-03");
    let format = "학교 홈페이지의 학생식당 식단 형식을 알아보지 못했습니다.";
    let other_week = "학교 홈페이지가 다른 주의 학생식당 식단을 보냈습니다.";
    let many = vec![entry("2031.03.03", &[]); 8].join(",");
    let corners: Vec<(&str, &str)> = vec![("일품", "밥"); 31];
    for (body, message) in [
        ("<html>오류</html>".to_string(), format.to_string()),
        ("{}".into(), format.into()),
        (r#"{"statusCode":200,"data":{}}"#.into(), format.into()),
        (r#"{"statusCode":200}"#.into(), format.into()),
        (
            r#"{"statusCode":"200","data":{"menuList":[]}}"#.into(),
            format.into(),
        ),
        (
            r#"{"statusCode":1201,"responseMessage":"NO AUTH","data":null}"#.into(),
            "학교 홈페이지가 학생식당 식단을 주지 않았습니다. (코드 1201)".into(),
        ),
        (answer(&entry("2031-03-03", &[])), format.into()),
        (answer(&entry("2031.3.3", &[])), format.into()),
        (answer(&entry("2031.02.30", &[])), format.into()),
        (answer(&entry("2031.03.02", &[])), other_week.into()),
        (answer(&entry("2031.03.10", &[])), other_week.into()),
        (
            answer(&[entry("2031.03.04", &[]), entry("2031.03.04", &[])].join(",")),
            format.into(),
        ),
        (answer(&many), format.into()),
        (answer(&entry("2031.03.04", &corners)), format.into()),
    ] {
        assert_eq!(
            parse(body.as_bytes(), monday).unwrap_err(),
            message,
            "{body}"
        );
    }
    // Nothing on any day is still a week: the school posted no menu.
    let empty = parse(answer("").as_bytes(), monday).unwrap();
    assert_eq!((empty.items.len(), empty.skipped), (0, 0));
}

#[test]
fn a_read_asks_for_this_week_and_the_next_from_monday_to_friday() {
    for today in ["2031-03-03", "2031-03-04", "2031-03-07", "2031-03-09"] {
        assert_eq!(
            weeks(day(today)),
            [day("2031-03-03"), day("2031-03-10")],
            "{today}"
        );
    }
    assert_eq!(monday_of(day("2031-03-10")), day("2031-03-10"));
    // Across a year's end.
    assert_eq!(
        weeks(day("2031-01-01")),
        [day("2030-12-30"), day("2031-01-06")]
    );
    assert_eq!(
        request(day("2030-12-30")).unwrap(),
        br#"{"configId":1,"stDate":"2030.12.30","enDate":"2031.01.03"}"#
    );
}
