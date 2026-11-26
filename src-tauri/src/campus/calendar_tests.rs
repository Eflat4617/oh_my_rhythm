//! The 학사 일정 page parser over the synthetic page of
//! `fixtures/academic-calendar.html` and hand-written date cells.
use super::*;

const PAGE: &str = include_str!("fixtures/academic-calendar.html");

fn day(value: &str) -> NaiveDate {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
}

fn rows(page: &Page) -> Vec<(String, String, &str)> {
    page.events
        .iter()
        .map(|event| {
            (
                event.start.to_string(),
                event.end.to_string(),
                event.title.as_str(),
            )
        })
        .collect()
}

#[test]
fn the_wide_table_of_the_shown_year_is_read_in_page_order() {
    let page = parse(PAGE).unwrap();
    assert_eq!(page.year, 2031);
    assert_eq!(page.offered, [2032, 2031, 2030, 2029, 2028, 2027]);
    let expected = [
        ("2031-03-04", "2031-03-04", "개강"),
        ("2031-03-04", "2031-03-10", "수강과목 확인 및 변경"),
        ("2031-03-13", "2031-03-13", "개강미사(오전 10시 30분)"),
        ("2031-04-21", "2031-04-27", "중간시험"),
        ("2031-05-01", "2031-05-31", "2031학년도 2학기 장학금 신청"),
        ("2031-05-22", "2031-05-22", "휴학원서 제출 마감"),
        ("2031-06-16", "2031-06-22", "학기말시험"),
        ("2031-06-23", "2031-06-23", "여름방학 시작, 계절수업 개강"),
        // Across months, under the later month's header.
        ("2031-06-30", "2031-07-03", "학기말성적 확인"),
        ("2031-07-14", "2031-07-14", "계절수업 종강"),
        ("2031-08-19", "2031-08-19", "전학년 수강신청"),
        ("2031-09-01", "2031-09-01", "개강"),
        ("2031-09-01", "2031-09-05", "수강과목 확인 및 변경"),
        ("2031-10-20", "2031-10-25", "중간시험"),
        // Two rows on one day stay two rows.
        ("2031-11-21", "2031-11-21", "휴학원서 제출 마감"),
        ("2031-11-21", "2031-11-21", "스터디 데이(휴강일)"),
        ("2031-12-16", "2031-12-22", "학기말시험"),
        // Across the new year.
        ("2031-12-30", "2032-01-02", "학기말성적 확인"),
        // `1 21(수)`: the period after the month is missing.
        ("2032-01-21", "2032-02-04", "2032학년도 1학기 휴⋅복학 신청"),
        ("2032-02-18", "2032-02-18", "학위수여식(오전 10시), 입학식"),
    ];
    assert_eq!(
        rows(&page),
        expected
            .iter()
            .map(|(start, end, title)| (start.to_string(), end.to_string(), *title))
            .collect::<Vec<_>>()
    );
    // A date cell without a date and `2. 25(목)` (a Wednesday) are left out,
    // not guessed; the narrow-screen copy is not read again.
    assert_eq!(page.skipped, 2);
}

#[test]
fn regular_date_cells_are_read_and_others_are_not() {
    let read =
        |cell: &str| days(cell, 2031).map(|(start, end)| (start.to_string(), end.to_string()));
    let both = |start: &str, end: &str| Some((start.to_string(), end.to_string()));
    assert_eq!(read("3. 4(화)"), both("2031-03-04", "2031-03-04"));
    assert_eq!(read(" 3.4(화) "), both("2031-03-04", "2031-03-04"));
    assert_eq!(read("3. 4(화)~10(월)"), both("2031-03-04", "2031-03-10"));
    assert_eq!(read("3. 4(화) ~ 10(월)"), both("2031-03-04", "2031-03-10"));
    assert_eq!(read("6. 30(월)~7. 3(목)"), both("2031-06-30", "2031-07-03"));
    assert_eq!(
        read("12. 30(화)~1. 2(금)"),
        both("2031-12-30", "2032-01-02")
    );
    assert_eq!(read("1 21(수)~2. 4(수)"), both("2032-01-21", "2032-02-04"));
    assert_eq!(read("1 21(수)~2 4(수)"), both("2032-01-21", "2032-02-04"));
    // A bare day before the start's is the next month's.
    assert_eq!(read("8. 28(목)~3(수)"), both("2031-08-28", "2031-09-03"));
    assert_eq!(read("12. 29(월)~4(일)"), both("2031-12-29", "2032-01-04"));
    // February into March crosses the academic year's end.
    assert_eq!(read("2. 26(목)~3. 2(화)"), both("2032-02-26", "2032-03-02"));
    assert_eq!(read("2. 29(일)"), both("2032-02-29", "2032-02-29"));
    for cell in [
        "",
        "2. 25(목)",       // a Wednesday
        "3. 4(수)",        // a Tuesday
        "3. 4(화)~10(화)", // the 10th is a Monday
        "2. 30(월)",       // no such day
        "13. 1(월)",
        "0. 1(월)",
        "3. 4", // no weekday
        "3. 4(화",
        "3. 4(Tue)",
        "3.4.(화)",
        "2031. 3. 4(화)",
        "03. 004(화)",
        "3. 4(화)~",
        "3. 4(화)~10(월) 예정",
        "3. 4(화) 오전",
        "3. 4(화), 3. 13(목)",
        "3. 4(화)-10(월)",
        "3. 13(목)~3. 4(화)", // ends before it starts
        "3. 4(화)~3. 4(수)",
        "2032학년도 1학기 장학금 신청",
        "추후 공지",
    ] {
        assert_eq!(read(cell), None, "{cell:?}");
    }
}

#[test]
fn events_longer_than_a_year_are_not_read() {
    // 2032-03-02 is the first Tuesday 3. 2 after 2031-03-04: 364 days.
    assert_eq!(
        days("3. 4(화)~3. 2(화)", 2031),
        Some((day("2031-03-04"), day("2032-03-02")))
    );
    // 3. 10 is a Wednesday only in 2032: 372 days, more than a year.
    assert_eq!(days("3. 4(화)~3. 10(수)", 2031), None);
}

fn page(table: &str, title: &str) -> String {
    format!(
        r#"<html><body><div class="text-[#1E1E1E] font-bold">{title}</div><div class="hidden md:block">{table}</div></body></html>"#
    )
}

fn group(header: &str, rows: &str) -> String {
    format!(
        r#"<div class="flex w-full"><div class="min-w-[240px]"><div class="text-[#861F1C]">{header}</div><div>March</div></div><div class="w-full h-full">{rows}</div></div>"#
    )
}

fn row(date: &str, content: &str) -> String {
    format!(
        r#"<div class="items-center flex"><div class="min-w-[240px]">{date}</div><div class="w-full">{content}</div></div>"#
    )
}

#[test]
fn event_names_are_text_only() {
    let table = group(
        "3월",
        &[
            row(
                "3. 4(화)",
                "<p>개강<script>alert('x')</script><style>p{}</style></p>",
            ),
            row("3. 13(목)", "<p>개강미사</p><p>(오전 10시 30분)</p>"),
            row("3. 14(금)", "<p><b>수강</b>신청 &amp; 변경</p>"),
            row("3. 15(토)", "<p>   </p>"),
            row(
                "3. 17(월)",
                &format!("<p>{}</p>", "가".repeat(MAX_TITLE_CHARS + 1)),
            ),
            row(
                "3. 18(화)",
                &format!("<p>{}</p>", "가".repeat(MAX_TITLE_CHARS)),
            ),
            r#"<div class="items-center flex"><div>3. 19(수)</div></div>"#.to_string(),
        ]
        .concat(),
    );
    let page = parse(&page(&table, "2031학년도 학사 일정")).unwrap();
    assert_eq!(
        page.offered,
        Vec::<i32>::new(),
        "no tab bar, no years offered"
    );
    let titles: Vec<_> = page
        .events
        .iter()
        .map(|event| event.title.clone())
        .collect();
    assert_eq!(
        titles,
        [
            "개강".to_string(),
            "개강미사 (오전 10시 30분)".to_string(),
            "수강신청 & 변경".to_string(),
            "가".repeat(MAX_TITLE_CHARS),
        ]
    );
    // An empty name, a name over the limit and a row without a name cell.
    assert_eq!(page.skipped, 3);
}

#[test]
fn a_page_without_its_year_or_table_is_refused() {
    let table = group("3월", &row("3. 4(화)", "<p>개강</p>"));
    assert!(parse(&page(&table, "2031학년도 학사 일정")).is_ok());
    for title in [
        "학사 일정",
        "31학년도 학사 일정",
        "2031학년도 학사일정",
        "1999학년도 학사 일정",
    ] {
        assert_eq!(
            parse(&page(&table, title)).unwrap_err(),
            "학사 일정 페이지에서 학년도를 찾지 못했습니다.",
            "{title}"
        );
    }
    // Rows outside a month group, or groups without a month header, are not
    // the table: the page's layout changed, so nothing is read.
    for table in [
        String::new(),
        row("3. 4(화)", "<p>개강</p>"),
        group("March", &row("3. 4(화)", "<p>개강</p>")),
        group("13월", &row("3. 4(화)", "<p>개강</p>")),
    ] {
        assert_eq!(
            parse(&page(&table, "2031학년도 학사 일정")).unwrap_err(),
            "학사 일정 표를 찾지 못했습니다."
        );
    }
    // The narrow-screen copy alone is not read either.
    let narrow = PAGE.replace(
        r#"<div class="hidden md:block">"#,
        r#"<div class="hidden">"#,
    );
    assert_eq!(
        parse(&narrow).unwrap_err(),
        "학사 일정 표를 찾지 못했습니다."
    );
    let header = group("2032년 1월", &row("1. 21(수)", "<p>휴학 신청</p>"));
    let page = parse(&page(&header, "2031학년도 학사 일정")).unwrap();
    assert_eq!(page.events[0].start, day("2032-01-21"));
}

#[test]
fn a_table_with_too_many_rows_is_refused() {
    let rows = row("3. 4(화)", "<p>개강</p>").repeat(MAX_ROWS + 1);
    assert_eq!(
        parse(&page(&group("3월", &rows), "2031학년도 학사 일정")).unwrap_err(),
        "학사 일정 표의 줄이 너무 많습니다."
    );
    let rows = row("3. 4(화)", "<p>개강</p>").repeat(MAX_ROWS);
    assert_eq!(
        parse(&page(&group("3월", &rows), "2031학년도 학사 일정"))
            .unwrap()
            .events
            .len(),
        MAX_ROWS
    );
}
