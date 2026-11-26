import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate } from './fixture';
import { campusState, mockCampus, releaseCampusFetch, type CampusFixtureOptions } from './campus-fixture';

// 학생식당 식단 (the `campus` extension; PHASE4-PLAN §2.7, B23; DECISIONS D45,
// U26): 설정 › 생활 정보's switch, 식단 받기 and 하루 한 번 자동으로 받기, the
// menu on today's row of 앞으로 7일 and in the calendar's day panel, and what
// they say when the read is old, failed or had no menu. Only the IPC boundary
// is mocked (campus-fixture.ts); the dishes are made up. It is Tuesday
// 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const ORIGIN = '· 쌀 : 국내산\n· 김치\n-배추 : 국내산\n*(O)는 고기·해산물·유제품·달걀이 없는 음식입니다.';
const DISHES: [string, string][] = [
  ['천원의아침밥', '미역국\n계란말이*케첩\n배추김치'],
  ['일품', '[덮밥] 불고기덮밥'],
  ['우정한식', '쌀밥\n된장찌개\n시금치나물(O)'],
];
const SHOWN = ['천원의아침밥 미역국 · 계란말이*케첩 · 배추김치', '일품 [덮밥] 불고기덮밥', '우정한식 쌀밥 · 된장찌개 · 시금치나물(O)'];
// This week with a menu Monday to Thursday (Friday a holiday), and the next one not posted yet.
const THIS_WEEK = { monday: '2026-11-23', origin: ORIGIN, days: { '2026-11-23': DISHES, '2026-11-24': DISHES, '2026-11-25': DISHES, '2026-11-26': DISHES } };
const NEXT_WEEK = { monday: '2026-11-30', origin: ORIGIN };

async function open(page: Page, options: CampusFixtureOptions = {}, desktop: Parameters<typeof mockDesktop>[1] = {}) {
  await mockDesktop(page, { count: 3, ...desktop });
  await mockCampus(page, options);
  await page.goto('/');
}
async function openCampus(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '생활 정보', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '학생식당 식단', exact: true })).toBeVisible();
}
const today = (page: Page) => page.locator('.week-pane .week-day').first();
const section = (page: Page) => page.locator('#campus-cafeteria');

test('off until turned on, nothing asked before 식단 받기, and the read reaches today\'s row', async ({ page }) => {
  await open(page, { cafeteriaReads: [{ weeks: [THIS_WEEK, { ...NEXT_WEEK, skipped: 1 }] }] });
  await expect(today(page)).toBeVisible();
  await expect(page.locator('.week-pane .event-cafeteria')).toHaveCount(0);
  await expect.poll(() => calls(page, 'campus_cafeteria')).toEqual([{ from: '2026-11-24', to: '2026-11-24' }]);

  await openCampus(page);
  const menu = page.getByRole('switch', { name: '학생식당 식단', exact: true });
  await expect(menu).toHaveAttribute('aria-checked', 'false');
  await expect(section(page).getByRole('button', { name: '식단 받기', exact: true })).toHaveCount(0);
  await menu.click();
  await expect(menu).toHaveAttribute('aria-checked', 'true');
  expect((await calls(page, 'campus_save_settings')).at(-1)).toEqual({ settings: { academic_calendar: true, dorm_menu: false, cafeteria_menu: true, cafeteria_daily: false } });
  await expect(page.getByRole('switch', { name: '하루 한 번 자동으로 받기', exact: true })).toHaveAttribute('aria-checked', 'false');
  await expect(section(page).locator('.campus-menu-week')).toHaveText(['아직 받은 식단이 없습니다. 식단 받기를 누르세요.']);
  expect(await callCount(page, 'campus_fetch_cafeteria')).toBe(0);

  await section(page).getByRole('button', { name: '식단 받기', exact: true }).click();
  await expect(section(page).locator('.archive-feedback')).toHaveText('학생식당 식단을 받았습니다. 식단이 있는 날은 이번 주 4일, 다음 주 0일입니다. 다음 주 식단은 아직 올라오지 않았습니다.');
  expect(await calls(page, 'campus_fetch_cafeteria')).toEqual([{}]);
  await expect(section(page).locator('.campus-menu-week')).toHaveText([
    '이번 주식단 있는 날 4일 · 11월 24일 오전 10:00에 받음',
    '다음 주올라온 식단 없음 · 건너뛴 코너 1개 · 11월 24일 오전 10:00에 받음',
  ]);

  await navigate(page, '오늘');
  const row = today(page).locator('.event-cafeteria');
  await expect(row.locator('.event-title')).toHaveText('학생식당 오늘 식단');
  await expect(row.locator('.cafeteria-dishes li')).toHaveText(SHOWN);
  await expect(row.locator('.event-meta')).toHaveText('11월 24일 오전 10:00에 받음');
  // Today's row alone holds it.
  await expect(page.locator('.week-pane .event-cafeteria')).toHaveCount(1);
  expect(await callCount(page, 'campus_fetch_cafeteria')).toBe(1);
});

test('the calendar\'s day panel lists a day\'s dishes and origin note, a read day without any says so, and no month cell changes', async ({ page }) => {
  await open(page, {
    settings: { cafeteria_menu: true },
    cafeteria: [{ ...THIS_WEEK, fetched_at: '2026-11-24T00:30:00Z' }, { ...NEXT_WEEK, fetched_at: '2026-11-24T00:30:00Z' }],
  }, { extensions: { calendar: true } });
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-25"]')).toHaveAttribute('aria-label', '11월 25일 수요일');
  await expect(page.locator('.calendar-entry', { hasText: '학생식당' })).toHaveCount(0);
  // The month's whole grid is read at once (at most 62 days).
  expect((await calls(page, 'campus_cafeteria')).at(-1)).toMatchObject({ to: expect.stringMatching(/^2026-12-/) });

  await page.locator('[data-day="2026-11-25"]').click();
  const panel = page.locator('.calendar-day-panel');
  const entry = panel.locator('.event-cafeteria');
  await expect(entry.locator('.event-title')).toHaveText('학생식당 식단');
  await expect(entry.locator('.cafeteria-dishes li')).toHaveText(SHOWN);
  await expect(entry.locator('.event-meta')).toHaveText('11월 24일 오전 9:30에 받음');
  const origin = panel.locator('.cafeteria-origin');
  await expect(origin.locator('p')).toBeHidden();
  await origin.getByText('원산지·표시', { exact: true }).click();
  await expect(origin.locator('p')).toHaveText(ORIGIN);

  // Friday's holiday and the next week, read without dishes: the panel says so.
  for (const day of ['2026-11-27', '2026-12-01']) {
    await page.locator(`[data-day="${day}"]`).click();
    await expect(entry.locator('.event-title')).toHaveText('학생식당 식단 없음');
    await expect(entry.locator('.cafeteria-dishes')).toHaveCount(0);
    await expect(panel.locator('.cafeteria-origin')).toHaveCount(0);
  }
  // A week never read shows nothing rather than a guess.
  await page.locator('[data-day="2026-12-08"]').click();
  await expect(entry).toHaveCount(0);
});

test('today says when the read is old, when today had no menu, and when nothing was read or the read failed', async ({ page }) => {
  await open(page, { settings: { cafeteria_menu: true }, cafeteria: [{ ...THIS_WEEK, fetched_at: '2026-11-21T01:00:00Z' }] });
  const row = today(page).locator('.event-cafeteria');
  await expect(row.locator('.event-meta')).toHaveText('11월 21일 오전 10:00에 받음 · 오래된 식단일 수 있습니다');
  await expect(row.locator('.cafeteria-dishes li')).toHaveCount(3);

  // A later 받기 that failed is said beside the dishes kept.
  await open(page, {
    settings: { cafeteria_menu: true },
    cafeteria: [{ monday: '2026-11-23', fetched_at: '2026-11-24T00:00:00Z', days: { '2026-11-23': DISHES } }],
    cafeteriaLast: { at: '2026-11-24T00:30:00Z', automatic: true, result: 'failed', error: '학교 서버 응답 시간이 초과되었습니다.' },
  });
  await expect(row.locator('.event-title')).toHaveText('학생식당 오늘은 식단이 없습니다');
  await expect(row.locator('.event-meta')).toHaveText('11월 24일 오전 9:00에 받음 · 마지막 받기 실패');

  await open(page, { settings: { cafeteria_menu: true } });
  const unread = today(page).getByRole('button', { name: /학생식당/ });
  await expect(unread).toHaveText(/학생식당 아직 받은 식단이 없습니다\s*설정 › 생활 정보에서 식단 받기/);

  await open(page, { settings: { cafeteria_menu: true }, cafeteriaLast: { at: '2026-11-24T00:30:00Z', automatic: true, result: 'failed', error: '학교 서버 응답 시간이 초과되었습니다.' } });
  await expect(unread).toHaveText(/학생식당 식단을 받지 못했습니다\s*학교 서버 응답 시간이 초과되었습니다\. · 설정 › 생활 정보에서 식단 받기/);
  await unread.click();
  await expect(page.getByRole('heading', { level: 3, name: '학생식당 식단', exact: true })).toBeVisible();
  await expect(section(page).locator('.campus-failed')).toHaveText('마지막 식단 받기(자동, 11월 24일 오전 9:30)에 실패했습니다. 학교 서버 응답 시간이 초과되었습니다.');
  expect(await callCount(page, 'campus_fetch_cafeteria')).toBe(0);
});

test('a failed 식단 받기 says why and keeps the weeks read, 취소 keeps nothing, and the automatic switch is only saved', async ({ page }) => {
  await open(page, {
    settings: { cafeteria_menu: true }, cafeteriaHold: true,
    cafeteria: [{ ...THIS_WEEK, fetched_at: '2026-11-23T01:00:00Z' }],
    cafeteriaReads: [{ error: '학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)' }, { weeks: [THIS_WEEK, NEXT_WEEK] }],
  });
  await openCampus(page);
  await expect(section(page).locator('.campus-menu-week')).toHaveText(['이번 주식단 있는 날 4일 · 11월 23일 오전 10:00에 받음']);
  await section(page).getByRole('button', { name: '식단 받기', exact: true }).click();
  await expect(section(page).getByText('받는 중…', { exact: true })).toBeVisible();
  await expect(section(page).locator('.archive-feedback')).toHaveText('학생식당 식단을 받는 중입니다.');
  await releaseCampusFetch(page);
  await expect(section(page).getByRole('alert')).toHaveText('학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)');
  await expect(section(page).locator('.campus-menu-week')).toHaveText(['이번 주식단 있는 날 4일 · 11월 23일 오전 10:00에 받음']);

  // Opened again, the last attempt still says how it ended.
  await navigate(page, '오늘');
  await openCampus(page);
  await expect(section(page).locator('.campus-failed')).toHaveText('마지막 식단 받기(11월 24일 오전 10:00)에 실패했습니다. 학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)');

  // 취소: the answer is dropped and the stored week stays as it was.
  await section(page).getByRole('button', { name: '식단 받기', exact: true }).click();
  await section(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(section(page).locator('.archive-feedback')).toHaveText('학생식당 식단 받기를 취소했습니다.');
  await expect(section(page).getByRole('button', { name: '식단 받기', exact: true })).toBeVisible();
  const state = await campusState(page);
  expect(state.cafeteria).toMatchObject({ mondays: ['2026-11-23'], fetching: false, last: { result: 'failed' } });

  // 하루 한 번 자동으로 받기 is saved and asks nothing now.
  const daily = page.getByRole('switch', { name: '하루 한 번 자동으로 받기', exact: true });
  await daily.click();
  await expect(daily).toHaveAttribute('aria-checked', 'true');
  expect((await calls(page, 'campus_save_settings')).at(-1)).toEqual({ settings: { academic_calendar: true, dorm_menu: false, cafeteria_menu: true, cafeteria_daily: true } });
  expect(await callCount(page, 'campus_fetch_cafeteria')).toBe(2);
});

test('학생식당 식단 off hides the menu, and with 생활 정보 off nothing is read', async ({ page }) => {
  await open(page, { settings: { cafeteria_menu: true }, cafeteria: [{ ...THIS_WEEK, fetched_at: '2026-11-24T00:30:00Z' }] }, { extensions: { calendar: true } });
  await expect(today(page).locator('.event-cafeteria .cafeteria-dishes li')).toHaveCount(3);
  await openCampus(page);
  await page.getByRole('switch', { name: '학생식당 식단', exact: true }).click();
  await expect(page.getByRole('switch', { name: '학생식당 식단', exact: true })).toHaveAttribute('aria-checked', 'false');
  await expect(page.getByRole('switch', { name: '하루 한 번 자동으로 받기', exact: true })).toHaveCount(0);
  await navigate(page, '오늘');
  await expect(page.locator('.week-pane .event-cafeteria')).toHaveCount(0);
  await navigate(page, '캘린더');
  await page.locator('[data-day="2026-11-25"]').click();
  await expect(page.locator('.calendar-day-panel .event-cafeteria')).toHaveCount(0);
  expect((await campusState(page)).cafeteria.mondays).toEqual(['2026-11-23']);

  await open(page, { enabled: false, settings: { cafeteria_menu: true }, cafeteria: [{ ...THIS_WEEK, fetched_at: '2026-11-24T00:30:00Z' }] }, { extensions: { calendar: true } });
  await expect(today(page)).toBeVisible();
  await navigate(page, '캘린더');
  await page.locator('[data-day="2026-11-25"]').click();
  await expect(page.locator('.event-cafeteria')).toHaveCount(0);
  for (const command of ['campus_status', 'campus_cafeteria', 'campus_fetch_cafeteria']) expect(await callCount(page, command)).toBe(0);
});

test('at 640 px the menu section, today\'s dishes and the day panel fit without scrolling sideways', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 900 });
  const long: [string, string][] = [['우정한식', '쌀밥\n'.repeat(3) + '아주 긴 이름의 특별한 오늘의 반찬 모둠과 곁들임 샐러드&드레싱'.repeat(3)], ...DISHES];
  await open(page, {
    settings: { cafeteria_menu: true, cafeteria_daily: true },
    cafeteria: [{ ...THIS_WEEK, days: { ...THIS_WEEK.days, '2026-11-24': long }, fetched_at: '2026-11-24T00:30:00Z' }, { ...NEXT_WEEK, fetched_at: '2026-11-24T00:30:00Z' }],
    cafeteriaLast: { at: '2026-11-24T00:40:00Z', automatic: true, result: 'failed', error: '학교 서버 응답 시간이 초과되었습니다.' },
  }, { extensions: { calendar: true } });
  await expect(today(page).locator('.cafeteria-dishes li')).toHaveCount(4);
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(await fits()).toBeLessThanOrEqual(0);
  await openCampus(page);
  await expect(section(page).locator('.campus-failed')).toBeVisible();
  expect(await fits()).toBeLessThanOrEqual(0);
  for (const control of [section(page).getByRole('button', { name: '식단 받기', exact: true }), page.getByRole('switch', { name: '하루 한 번 자동으로 받기', exact: true }), page.getByRole('switch', { name: '학생식당 식단', exact: true })]) {
    const box = await control.boundingBox();
    expect(box && box.x + box.width).toBeLessThanOrEqual(640);
  }
  await navigate(page, '캘린더');
  await page.locator('[data-day="2026-11-24"]').click();
  await page.locator('.cafeteria-origin summary').click();
  await expect(page.locator('.cafeteria-origin p')).toBeVisible();
  expect(await fits()).toBeLessThanOrEqual(0);
});
