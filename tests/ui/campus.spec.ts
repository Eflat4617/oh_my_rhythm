import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate } from './fixture';
import { mockPlanner } from './planner-fixture';
import { campusState, mockCampus, releaseCampusFetch, type CampusFixtureOptions } from './campus-fixture';

// 생활 정보 (the `campus` extension; PHASE4-PLAN §2.7, C23; DECISIONS D45):
// 설정 › 생활 정보 with its two switches and 받기, the academic calendar's rows
// in the calendar month and on 앞으로 7일, the dormitory's menu week on today's
// row and in the calendar's day panel, and the 개강 rows offered to 설정 › 학기.
// Only the IPC boundary is mocked (campus-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul: academic year 2026.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const OFFERED = [2027, 2026, 2025, 2024, 2023, 2022];
// What the 2026 page holds around today: a span across the month's end, one day, and the second term's start.
const YEAR_2026: [string, string, string][] = [
  ['2026-09-01', '2026-09-01', '개강'],
  ['2026-11-26', '2026-12-02', '2027학년도 1학기 휴⋅복학 신청'],
  ['2026-11-28', '2026-11-28', '개강미사(오전 10시 30분)'],
  ['2026-12-15', '2026-12-21', '학기말시험'],
];
const MENU_THIS_WEEK = { document_id: 3, title: '11월 23일~11월 29일 식단', start_day: '2026-11-23', end_day: '2026-11-29', published_at: '2026-11-22 09:00:00' };
const MENU_LAST_WEEK = { document_id: 2, title: '11월 16일~11월 22일 식단', start_day: '2026-11-16', end_day: '2026-11-22', published_at: '2026-11-15 09:00:00' };

async function open(page: Page, options: CampusFixtureOptions = {}, desktop: Parameters<typeof mockDesktop>[1] = {}) {
  await mockDesktop(page, { count: 3, ...desktop });
  await mockCampus(page, options);
  await page.goto('/');
}
async function openCampus(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '생활 정보', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '학사 일정', exact: true })).toBeVisible();
}
const weekDay = (page: Page, index: number) => page.locator('.week-pane .week-day').nth(index);

test('before 받기 nothing is shown or asked for; 받기 reads the year picked and the rows reach the calendar and 앞으로 7일', async ({ page }) => {
  await open(page, { pages: { 2026: { events: YEAR_2026, skipped: 2, offered: OFFERED } } });
  // Today reads what is stored (nothing yet) and never asks the school.
  await expect(weekDay(page, 0)).toBeVisible();
  await expect(page.locator('.week-pane .event-campus')).toHaveCount(0);
  await expect.poll(() => calls(page, 'campus_events')).toEqual([{ from: '2026-11-24', to: '2026-11-30' }]);

  await navigate(page, '설정');
  // 생활 정보 follows 사이버캠퍼스 among the panes.
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button')).toContainText(['게시판', '사이버캠퍼스', '생활 정보', '개인화']);
  await openCampus(page);
  await expect(page.getByText('아직 받은 학사 일정이 없습니다. 학년도를 고르고 받기를 누르세요.')).toBeVisible();
  await expect(page.getByRole('switch', { name: '학사 일정', exact: true })).toHaveAttribute('aria-checked', 'true');
  await expect(page.getByRole('switch', { name: '기숙사 식단', exact: true })).toHaveAttribute('aria-checked', 'false');
  // Before the first read only this academic year is offered.
  const year = page.getByLabel('받을 학년도', { exact: true });
  await expect(year).toHaveValue('2026');
  await expect(year.locator('option')).toHaveText(['2026학년도']);
  expect(await callCount(page, 'campus_fetch_calendar')).toBe(0);

  await page.getByRole('button', { name: '받기', exact: true }).click();
  await expect(page.locator('#campus-calendar .archive-feedback')).toHaveText('2026학년도 학사 일정 4개를 받았습니다. 형식이 달라 건너뛴 줄이 2개 있습니다.');
  expect(await calls(page, 'campus_fetch_calendar')).toEqual([{ year: 2026 }]);
  await expect(page.locator('.campus-year')).toHaveText(['2026학년도일정 4개 · 건너뛴 줄 2개 · 11월 24일 오전 10:00에 받음']);
  // The page's tabs are offered now, and a year kept reads 다시 받기.
  await expect(year.locator('option')).toHaveText(OFFERED.map((value) => value + '학년도'));
  await expect(page.getByRole('button', { name: '다시 받기', exact: true })).toBeVisible();
  await year.selectOption('2027');
  await expect(page.getByRole('button', { name: '받기', exact: true })).toBeVisible();

  // The calendar month counts the rows on every day they cover; the day panel lists them first.
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-28"]')).toHaveAttribute('aria-label', '11월 28일 토요일, 학사 일정 2개');
  await expect(page.locator('[data-day="2026-12-01"]')).toHaveAttribute('aria-label', '12월 1일 화요일, 학사 일정 1개');
  await expect(page.locator('[data-day="2026-11-28"] .calendar-entry')).toHaveText(['2027학년도 1학기 휴⋅복학 신청', '개강미사(오전 10시 30분)']);
  await page.locator('[data-day="2026-11-28"]').click();
  const panel = page.locator('.calendar-day-panel .event-campus');
  await expect(panel).toHaveText([/학사 2027학년도 1학기 휴⋅복학 신청\s*학사 일정 · 11월 26일–12월 2일/, /학사 개강미사\(오전 10시 30분\)\s*학사 일정$/]);

  // 앞으로 7일 lists them on their days and opens the calendar on the day.
  await navigate(page, '오늘');
  await expect(weekDay(page, 0).locator('.event-campus')).toHaveCount(0);
  await expect(weekDay(page, 2).locator('.event-campus')).toHaveText([/학사 2027학년도 1학기 휴⋅복학 신청\s*학사 일정 · 11월 26일–12월 2일 · 캘린더에서 보기/]);
  await expect(weekDay(page, 4).locator('.event-campus')).toHaveCount(2);
  await expect(page.locator('.week-pane .pane-footnote').last()).toContainText('학사 일정은 설정 › 생활 정보에서 마지막으로 받은 학교 홈페이지의 일정입니다.');
  await weekDay(page, 4).locator('.event-campus').first().click();
  await expect(page.getByRole('heading', { name: '11월 28일 토요일', exact: true })).toBeVisible();
  // Nothing asked the school but the one 받기.
  expect(await callCount(page, 'campus_fetch_calendar')).toBe(1);
});

test('a failed 받기 says why and keeps the rows, 취소 keeps nothing, and 학사 일정 off hides the rows', async ({ page }) => {
  await open(page, {
    hold: true, offered: [2027, 2026],
    years: [{ year: 2026, fetched_at: '2026-11-20T01:00:00Z', events: YEAR_2026 }],
    pages: { 2026: { events: YEAR_2026.slice(0, 1), offered: [2027, 2026] } },
  }, { extensions: { calendar: true } });
  await openCampus(page);
  await expect(page.locator('.campus-year')).toHaveText(['2026학년도일정 4개 · 11월 20일 오전 10:00에 받음']);
  const year = page.getByLabel('받을 학년도', { exact: true });
  await year.selectOption('2027');
  await page.getByRole('button', { name: '받기', exact: true }).click();
  // While it runs the year is fixed and only 취소 is offered.
  await expect(page.getByText('받는 중…', { exact: true })).toBeVisible();
  await expect(year).toBeDisabled();
  await expect(page.locator('#campus-calendar .archive-feedback')).toHaveText('학사 일정을 받는 중입니다.');
  await releaseCampusFetch(page);
  await expect(page.locator('#campus-calendar [role=alert]')).toHaveText('학교 홈페이지에 2027학년도 학사 일정이 없습니다.');
  await expect(page.locator('.campus-year')).toHaveText(['2026학년도일정 4개 · 11월 20일 오전 10:00에 받음']);

  // Opened again, the last attempt still says how it ended.
  await navigate(page, '오늘');
  await openCampus(page);
  await expect(page.locator('.campus-failed')).toHaveText('마지막 받기(2027학년도, 11월 24일 오전 10:00)에 실패했습니다. 학교 홈페이지에 2027학년도 학사 일정이 없습니다.');

  // 취소: the answer is dropped and the stored year stays as it was.
  await year.selectOption('2026');
  await page.getByRole('button', { name: '다시 받기', exact: true }).click();
  await page.getByRole('button', { name: '취소', exact: true }).click();
  await expect(page.locator('#campus-calendar .archive-feedback')).toHaveText('학사 일정 받기를 취소했습니다.');
  await expect(page.getByRole('button', { name: '다시 받기', exact: true })).toBeVisible();
  const state = await campusState(page);
  expect(state.events).toHaveLength(4);
  expect(state.last).toMatchObject({ year: 2027, result: 'failed' });
  expect(state.fetching).toBe(false);

  // 학사 일정 off: no 받기, and the calendar shows none of the rows kept.
  await page.getByRole('switch', { name: '학사 일정', exact: true }).click();
  await expect(page.getByRole('switch', { name: '학사 일정', exact: true })).toHaveAttribute('aria-checked', 'false');
  expect((await calls(page, 'campus_save_settings')).at(-1)).toEqual({ settings: { academic_calendar: false, dorm_menu: false, cafeteria_menu: false, cafeteria_daily: false } });
  await expect(year).toHaveCount(0);
  await expect(page.locator('.campus-year')).toHaveCount(0);
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-28"]')).toHaveAttribute('aria-label', '11월 28일 토요일');
  expect((await campusState(page)).events).toHaveLength(4);
});

test('기숙사 식단 puts this week\'s menu post on today\'s row and in the calendar day panel, and opens it', async ({ page }) => {
  await open(page, { menus: [MENU_THIS_WEEK, MENU_LAST_WEEK] }, { extensions: { calendar: true } });
  await expect(weekDay(page, 0)).toBeVisible();
  // Off by default: nothing on today's row.
  await expect(page.locator('.week-pane .event-menu')).toHaveCount(0);

  await openCampus(page);
  const dorm = page.getByRole('switch', { name: '기숙사 식단', exact: true });
  await dorm.click();
  await expect(dorm).toHaveAttribute('aria-checked', 'true');
  expect((await calls(page, 'campus_save_settings')).at(-1)).toEqual({ settings: { academic_calendar: true, dorm_menu: true, cafeteria_menu: false, cafeteria_daily: false } });
  await expect(page.locator('.campus-week')).toHaveText('이번 주11월 23일–29일 식단 글이 있습니다.');
  // The feed is on, so no caution.
  await expect(page.locator('.campus-caution')).toHaveCount(0);

  await navigate(page, '오늘');
  const menu = page.getByRole('button', { name: '기숙사 식단 11월 23일–29일 글을 열어 식단표 보기', exact: true });
  await expect(weekDay(page, 0).locator('.event-menu')).toHaveCount(1);
  // Today's row alone holds it.
  await expect(page.locator('.week-pane .event-menu')).toHaveCount(1);
  await menu.click();
  await expect(page.locator('.archive-reader')).toContainText('11월 23일~11월 29일 식단');
  await page.getByRole('button', { name: /목록으로 돌아가기/ }).click();
  await expect(menu).toBeFocused();

  // The calendar: every day of the week lists it in the day panel, no month cell does.
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-24"]')).toHaveAttribute('aria-label', '11월 24일 화요일, 오늘');
  await expect(page.locator('[data-day="2026-11-24"] .calendar-entry')).toHaveCount(0);
  await page.locator('[data-day="2026-11-20"]').click();
  const lastWeek = page.getByRole('button', { name: '기숙사 식단 11월 16일–22일 글을 열어 식단표 보기', exact: true });
  await expect(lastWeek).toBeVisible();
  await lastWeek.click();
  await expect(page.locator('.archive-reader')).toContainText('11월 16일~11월 22일 식단');
  await page.keyboard.press('Escape');
  await expect(lastWeek).toBeFocused();
});

test('with the notice feed off 설정 › 생활 정보 says no new menu post arrives, and the posts kept still show', async ({ page }) => {
  await open(page, { settings: { dorm_menu: true }, menus: [MENU_THIS_WEEK] }, { enabled: false });
  await expect(weekDay(page, 0).locator('.event-menu')).toHaveCount(1);
  await openCampus(page);
  await expect(page.locator('.campus-caution')).toHaveText('서강대학교 공지 확장 기능이 꺼져 있어 새 식단 글이 오지 않습니다. 이미 받은 글은 그대로 보입니다.확장 기능 설정 열기');
  await page.getByRole('button', { name: '확장 기능 설정 열기', exact: true }).click();
  await page.getByRole('switch', { name: '서강대학교 공지 사용 설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '생활 정보', exact: true }).click();
  await expect(page.locator('.campus-week')).toHaveText('이번 주11월 23일–29일 식단 글이 있습니다.');
  await expect(page.locator('.campus-caution')).toHaveCount(0);
  // With 기숙사 식단 off the caution has nothing to warn about.
  await page.getByRole('switch', { name: '기숙사 식단', exact: true }).click();
  await expect(page.locator('.campus-week')).toHaveCount(0);
});

test('생활 정보 off reads nothing and has no pane; turned on, its rows appear', async ({ page }) => {
  await open(page, { enabled: false, settings: { dorm_menu: true }, menus: [MENU_THIS_WEEK], years: [{ year: 2026, fetched_at: '2026-11-20T01:00:00Z', events: YEAR_2026 }] }, { extensions: { calendar: true } });
  await expect(weekDay(page, 0)).toBeVisible();
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-28"]')).toHaveAttribute('aria-label', '11월 28일 토요일');
  await navigate(page, '설정');
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '생활 정보', exact: true })).toHaveCount(0);
  for (const command of ['campus_status', 'campus_events', 'campus_dorm_menu']) expect(await callCount(page, command)).toBe(0);

  await page.getByRole('switch', { name: '생활 정보 사용 설정', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '생활 정보', exact: true })).toBeVisible();
  await navigate(page, '오늘');
  await expect(weekDay(page, 0).locator('.event-menu')).toHaveCount(1);
  await expect(weekDay(page, 2).locator('.event-campus')).toHaveCount(1);
});

test('설정 › 학기 offers the academic calendar\'s 개강 rows as the first day, filling nothing until one is picked', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true });
  await mockCampus(page, { years: [
    { year: 2027, fetched_at: '2026-11-20T01:00:00Z', events: [['2027-03-02', '2027-03-02', '개강']] },
    { year: 2026, fetched_at: '2026-11-20T01:00:00Z', events: [['2026-03-03', '2026-03-03', '개강'], ...YEAR_2026] },
  ] });
  await page.goto('/');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  // 200 days either way: the first term's 개강 is too far back, and only rows named exactly 개강 count.
  const offer = page.locator('.campus-dates');
  await expect(offer).toHaveText(/^학사 일정의 개강: 9월 1일 \(화\) 2027년 3월 2일 \(화\)\s*종강은 학사 일정에 없어 직접 넣어 주세요\.$/);
  // Today's week read its own days first.
  expect((await calls(page, 'campus_events')).at(-1)).toEqual({ from: '2026-05-08', to: '2027-06-12' });
  const start = page.getByLabel('개강일', { exact: true });
  await expect(start).toHaveValue('');
  const first = page.getByRole('button', { name: '9월 1일 화요일을 개강일로 쓰기', exact: true });
  await expect(first).toHaveAttribute('aria-pressed', 'false');
  await first.click();
  await expect(start).toHaveValue('2026-09-01');
  await expect(start).toBeFocused();
  await expect(first).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByLabel('종강일', { exact: true })).toHaveValue('');
});

test('설정 › 학기 offers nothing while 생활 정보 or 학사 일정 is off', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true });
  await mockCampus(page, { enabled: false, years: [{ year: 2026, fetched_at: '2026-11-20T01:00:00Z', events: YEAR_2026 }] });
  await page.goto('/');
  await navigate(page, '설정');
  const panes = page.getByRole('navigation', { name: '설정 항목', exact: true });
  await panes.getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.getByLabel('개강일', { exact: true })).toBeVisible();
  await expect(page.locator('.campus-dates')).toHaveCount(0);
  expect(await callCount(page, 'campus_events')).toBe(0);

  await panes.getByRole('button', { name: '확장 기능', exact: true }).click();
  await page.getByRole('switch', { name: '생활 정보 사용 설정', exact: true }).click();
  await panes.getByRole('button', { name: '생활 정보', exact: true }).click();
  await page.getByRole('switch', { name: '학사 일정', exact: true }).click();
  await expect(page.getByRole('switch', { name: '학사 일정', exact: true })).toHaveAttribute('aria-checked', 'false');
  await panes.getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.getByLabel('개강일', { exact: true })).toBeVisible();
  await expect.poll(() => callCount(page, 'campus_events')).toBe(1);
  await expect(page.locator('.campus-dates')).toHaveCount(0);
});

test('at 640 px 설정 › 생활 정보 and the week\'s rows fit without scrolling sideways', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 900 });
  await open(page, { settings: { dorm_menu: true }, menus: [MENU_THIS_WEEK], offered: OFFERED, last: { year: 2027, at: '2026-11-24T00:30:00Z', result: 'failed', error: '학교 홈페이지에 2027학년도 학사 일정이 없습니다.' },
    years: [{ year: 2026, fetched_at: '2026-11-20T01:00:00Z', skipped: 2, events: YEAR_2026 }] }, { enabled: false });
  await expect(weekDay(page, 2).locator('.event-campus')).toHaveCount(1);
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(await fits()).toBeLessThanOrEqual(0);
  await openCampus(page);
  await expect(page.locator('.campus-caution')).toBeVisible();
  await expect(page.locator('.campus-failed')).toBeVisible();
  expect(await fits()).toBeLessThanOrEqual(0);
  for (const control of [page.getByRole('button', { name: '다시 받기', exact: true }), page.getByLabel('받을 학년도', { exact: true }), page.getByRole('switch', { name: '기숙사 식단', exact: true })]) {
    const box = await control.boundingBox();
    expect(box && box.x + box.width).toBeLessThanOrEqual(640);
  }
});
