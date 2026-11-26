import { expect, test, type Locator, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import { emitOverloadAlert, failPlannerNext, mockPlanner, overloadAlertListening, plannerCommitment, plannerSemesterState, plannerTerm } from './planner-fixture';
import type { PlannerOverviewWeek } from '../../src/lib/types';

// 학기 보기 (TermOverview.svelte in CalendarView.svelte; PHASE4-PLAN §2.4, C21;
// DECISIONS D42): the calendar's second view shows a term week by week with
// its load in words and numbers, counts what cannot be turned into time, opens
// the month on a week, offers 시험 준비 on an exam's week and the 과부하 주 알림
// switch, and opens on the week of a clicked 과부하 주 alert. Only the IPC
// boundary is mocked (planner-fixture.ts). It is Tuesday 2026-11-24, 10:00 in
// Seoul, the owner's zone; the term runs 2026-09-01 to 12-21, seventeen weeks
// from Monday 08-31, so this is its 13주차.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(date + 'T' + time + ':00+09:00').toISOString();
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

const term = plannerTerm();
const exam = (n: number, title: string, date: string) => plannerCommitment({
  id: id(n), title, start_at: at('10:00', date), end_at: at('12:00', date), kind: 'exam', term_id: term.id,
});
// Thursday 12-03 (14주차) and a past one on Friday 11-20 (12주차).
const dataStructures = exam(0xd401, '자료구조', '2026-12-03');
const algebra = exam(0xd402, '선형대수', '2026-11-20');
// By Monday; a week not named owes nothing and has 20 hours (none once past).
const overviewWeeks: Record<string, Partial<PlannerOverviewWeek>> = {
  '2026-11-16': { done_min: 180 },
  '2026-11-23': { open_min: 600, available_min: 480, planned_min: 300, remaining_min: 200, done_min: 60, notice_deadline_count: 1 },
  '2026-11-30': { planned_min: 600, remaining_min: 420, assignment_count: 2 },
  '2026-12-07': { remaining_min: 120, unestimated_count: 2, academic_event_count: 1 },
  '2026-12-14': { open_min: 0, available_min: 0, remaining_min: 90 },
};
const overview = { undated_count: 1, undated_min: 45, assignments_counted: true };

const views = (page: Page) => page.getByRole('group', { name: '캘린더 보기', exact: true });
const weeks = (page: Page) => page.getByRole('list', { name: '주별 부하', exact: true }).locator(':scope > li');
const week = (page: Page, monday: string) => page.locator(`#term-week-${monday}`);
const row = (page: Page, monday: string) => page.locator('li', { has: week(page, monday) });

async function setUp(page: Page, options: Parameters<typeof mockPlanner>[1] = {}, extensions: Record<string, boolean> = {}) {
  await mockDesktop(page, { extensions: { planner: true, ...extensions } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [algebra, dataStructures], overviewWeeks, overview, ...options });
  await page.goto('/');
}
async function openTerm(page: Page) {
  await navigate(page, '캘린더');
  await views(page).getByRole('button', { name: '학기', exact: true }).click();
  await expect(weeks(page).first()).toBeVisible();
}
async function expectWeek(item: Locator, load: string, details: string[]) {
  await expect(item.locator('.term-week-load')).toHaveText(load);
  await expect(item.locator('.term-week-detail')).toHaveText(details);
}

test('the 학기 view shows each week\'s load in words and numbers and counts what has no time', async ({ page }) => {
  await setUp(page);
  await navigate(page, '캘린더');
  const month = views(page).getByRole('button', { name: '달', exact: true });
  const termView = views(page).getByRole('button', { name: '학기', exact: true });
  await expect(month).toHaveAttribute('aria-pressed', 'true');
  expect(await calls(page, 'planner_term_overview')).toEqual([]);
  await termView.click();

  // The control is the view's own now, and keeps the focus.
  await expect(views(page).getByRole('button', { name: '학기', exact: true })).toBeFocused();
  await expect(views(page).getByRole('button', { name: '학기', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('heading', { level: 2, name: '2026년 2학기' })).toBeVisible();
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toHaveCount(0);
  await expect(page.locator('.term-summary')).toHaveText('9월 1일–12월 21일 · 17주 · 지금 13주차');
  expect(await calls(page, 'planner_term_overview')).toEqual([{}]);
  // The weeks still to come lead; the twelve past ones wait behind a button.
  await expect(weeks(page)).toHaveCount(5);
  const pastWeeks = page.getByRole('button', { name: '지난 주 12개 보기', exact: true });
  await expect(pastWeeks).toHaveAttribute('aria-expanded', 'false');
  // This week counts from now, and today's week is the selected one.
  const now = row(page, '2026-11-23');
  await expect(now.locator('.term-week-name')).toHaveText('13주차 11월 23일–29일 이번 주');
  await expect(now).toHaveClass(/selected/);
  await expectWeek(now, '과부하 예상 104% · 할 일 8시간 20분 · 쓸 수 있는 시간 8시간 (지금부터)', ['블록 5시간 · 남은 예상 3시간 20분 · 끝낸 블록 1시간', '시간 모름 · 공지 마감 1개']);
  await expectWeek(row(page, '2026-11-30'), '빠듯함 85% · 할 일 17시간 · 쓸 수 있는 시간 20시간', ['블록 10시간 · 남은 예상 7시간', '시험 1개', '시간 모름 · 과제 마감 2개']);
  await expectWeek(row(page, '2026-12-07'), '여유 10% · 할 일 2시간 · 쓸 수 있는 시간 20시간', ['남은 예상 2시간', '학사 일정 1개', '시간 모름 · 예상 없는 할 일 2개']);
  // Work in a week without time is too much whatever its size.
  await expectWeek(row(page, '2026-12-14'), '과부하 예상 · 할 일 1시간 30분 · 쓸 수 있는 시간 없음', ['남은 예상 1시간 30분']);
  await expectWeek(row(page, '2026-12-21'), '할 일 없음 · 쓸 수 있는 시간 20시간', []);

  await pastWeeks.click();
  await expect(weeks(page)).toHaveCount(17);
  await expect(page.getByRole('button', { name: '지난 주 접기', exact: true })).toHaveAttribute('aria-expanded', 'true');
  await expect(weeks(page).first().locator('.term-week-name')).toHaveText('1주차 8월 31일–9월 6일');
  // A past week has only what was finished; its exam is counted.
  await expectWeek(row(page, '2026-11-16'), '지난 주 · 끝낸 블록 3시간', ['시험 1개']);
  await expect(page.locator('.term-footnote')).toHaveText('개수는 캘린더에 보이는 날짜의 주에 셉니다: 시험, 사이버캠퍼스 과제 마감, 저장한 공지의 마감, 예상 시간이 없는 할 일. 마감 없는 할 일 1개(남은 예상 45분)는 어느 주에도 넣지 않았습니다.');

  // The way the load is reckoned is one press away.
  await page.getByRole('button', { name: '부하 설명', exact: true }).click();
  await expect(page.getByText('85%부터 빠듯함, 100%를 넘으면 과부하 예상입니다.', { exact: false })).toBeVisible();
});

test('a week opens the month on it, and 달 and 학기 trade places with the focus kept', async ({ page }) => {
  await setUp(page);
  await openTerm(page);

  await week(page, '2026-12-07').click();
  await expect(page.getByRole('heading', { name: '2026년 12월' })).toBeVisible();
  await expect(page.locator('[data-day="2026-12-07"]')).toBeFocused();
  await expect(views(page).getByRole('button', { name: '달', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('heading', { name: '12월 7일 월요일' })).toBeVisible();

  // Back in 학기, the week of the day picked in the month is marked.
  await views(page).getByRole('button', { name: '학기', exact: true }).click();
  await expect(row(page, '2026-12-07')).toHaveClass(/selected/);
  await expect(row(page, '2026-11-23')).not.toHaveClass(/selected/);
  // This week opens on today rather than its Monday.
  await week(page, '2026-11-23').click();
  await expect(page.locator('[data-day="2026-11-24"]')).toBeFocused();

  await views(page).getByRole('button', { name: '학기', exact: true }).click();
  await views(page).getByRole('button', { name: '달', exact: true }).click();
  await expect(views(page).getByRole('button', { name: '달', exact: true })).toBeFocused();
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toBeVisible();
});

test('without a term it shows the 16 weeks from this one; a term picked shows its own weeks', async ({ page }) => {
  const spring = plannerTerm({ id: id(0xd102), title: '2026년 1학기', start_date: '2026-03-02', end_date: '2026-06-19' });
  await setUp(page, { terms: [spring], commitments: [] });
  await openTerm(page);

  await expect(page.getByRole('heading', { level: 2, name: '앞으로 16주' })).toBeVisible();
  await expect(weeks(page)).toHaveCount(16);
  await expect(page.locator('.term-week-number')).toHaveText(['이번 주', '다음 주', ...Array.from({ length: 14 }, (_, index) => `${index + 2}주 뒤`)]);
  await expect(weeks(page).first()).toHaveClass(/selected/);
  await expect(page.locator('.term-summary')).toHaveText('학기가 없어 이번 주부터 16주를 보여 줍니다. 설정 › 학기에서 학기 넣기');
  const pick = page.getByRole('combobox', { name: '학기', exact: true });
  await expect(pick.locator('option')).toHaveText(['앞으로 16주', '2026년 1학기']);
  await expect(pick).toHaveValue('');

  await pick.selectOption(spring.id);
  await expect(page.getByRole('heading', { level: 2, name: '2026년 1학기' })).toBeVisible();
  expect(await calls(page, 'planner_term_overview')).toEqual([{}, { termId: spring.id }]);
  await expect(weeks(page)).toHaveCount(16);
  await expect(page.locator('.term-week-number').first()).toHaveText('1주차');
  await expect(page.locator('.term-level')).toHaveText(Array(16).fill('지난 주'));
  // A term all past shows every week: there is nothing ahead to lead.
  await expect(page.getByRole('button', { name: /^지난 주/ })).toHaveCount(0);
  await pick.selectOption('');
  await expect(page.getByRole('heading', { level: 2, name: '앞으로 16주' })).toBeVisible();

  await page.getByRole('button', { name: '설정 › 학기에서 학기 넣기', exact: true }).click();
  await expect(page.locator('#settings-pane-title')).toHaveText('학기');
});

test('an exam\'s week opens 시험 준비 on it, while the 시험 준비 switch is on', async ({ page }) => {
  await setUp(page);
  await openTerm(page);

  // Only the exam not started yet offers it.
  await expect(page.getByRole('button', { name: /시험 준비$/ })).toHaveText(['자료구조 시험 준비']);
  const prepare = row(page, '2026-11-30').getByRole('list', { name: '14주차 시험 준비' }).getByRole('button', { name: '자료구조 시험 준비' });
  await prepare.click();
  const dialog = page.getByRole('dialog', { name: '시험 준비', exact: true });
  await expect(dialog.getByRole('heading', { level: 3, name: '준비할 시험을 골라 주세요' })).toBeFocused();
  await expect(dialog.getByRole('checkbox', { name: '자료구조', exact: false })).toBeChecked();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(prepare).toBeFocused();
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([]);
});

test('with 시험 준비 off an exam is only counted', async ({ page }) => {
  await setUp(page, { semesterSettings: { exam_prep: false } });
  await openTerm(page);
  await expect(row(page, '2026-11-30').locator('.term-week-detail')).toContainText(['시험 1개']);
  await expect(page.getByRole('button', { name: /시험 준비$/ })).toHaveCount(0);
});

test('the 과부하 주 알림 box saves the switch, and a refusal leaves it as stored', async ({ page }) => {
  await setUp(page);
  await openTerm(page);
  const box = page.getByRole('checkbox', { name: '과부하 주 알림', exact: true });
  await expect(box).not.toBeChecked();
  await box.check();
  await expect(box).toBeChecked();
  expect(await calls(page, 'planner_save_semester_settings')).toEqual([{ settings: { calendar_view: true, exam_prep: true, overload_alerts: true } }]);
  expect((await plannerSemesterState(page)).settings.overload_alerts).toBe(true);

  await failPlannerNext(page, 'planner_save_semester_settings', { code: 'forbidden', message: '학기 확장 기능이 꺼져 있습니다.', issues: [] });
  await box.click();
  await expect(page.getByRole('alert')).toHaveText('학기 확장 기능이 꺼져 있습니다.');
  await expect(box).toBeChecked();
  expect((await plannerSemesterState(page)).settings.overload_alerts).toBe(true);
});

test('a clicked 과부하 주 alert opens its week in 학기, in the term holding it, or else the month', async ({ page }) => {
  const winter = plannerTerm({ id: id(0xd103), title: '2026년 겨울 계절학기', start_date: '2026-12-28', end_date: '2027-01-22' });
  await setUp(page, { terms: [term, winter] });
  await expect.poll(() => overloadAlertListening(page)).toBe(true);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');

  await emitOverloadAlert(page, '2026-12-07');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('캘린더');
  await expect(page.getByRole('heading', { level: 2, name: '2026년 2학기' })).toBeVisible();
  await expect(week(page, '2026-12-07')).toBeFocused();
  await expect(row(page, '2026-12-07')).toHaveClass(/selected/);
  // A past week unfolds the weeks before this one.
  await emitOverloadAlert(page, '2026-11-16');
  await expect(week(page, '2026-11-16')).toBeFocused();
  await expect(page.getByRole('button', { name: '지난 주 접기', exact: true })).toBeVisible();

  // A week past the term's last is read in the term that holds it.
  await emitOverloadAlert(page, '2026-12-28');
  await expect(page.getByRole('heading', { level: 2, name: '2026년 겨울 계절학기' })).toBeVisible();
  await expect(week(page, '2026-12-28')).toBeFocused();
  expect((await calls(page, 'planner_term_overview')).at(-1)).toEqual({ termId: winter.id });

  // A week no view holds opens in the month.
  await emitOverloadAlert(page, '2027-03-01');
  await expect(page.getByRole('heading', { name: '2027년 3월' })).toBeVisible();
  await expect(page.locator('[data-day="2027-03-01"]')).toBeFocused();
});

test('an alert clicked before the window listened opens once the app is ready', async ({ page }) => {
  await setUp(page, { pendingOverloadAlert: '2026-11-30' });
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('캘린더');
  await expect(week(page, '2026-11-30')).toBeFocused();
  expect(await calls(page, 'planner_overload_alert_activation')).toHaveLength(1);
});

test('with 캘린더에 학기 보기 off there is no 학기 view, and an alert opens the month on its week', async ({ page }) => {
  await setUp(page, { semesterSettings: { calendar_view: false } });
  await expect.poll(() => overloadAlertListening(page)).toBe(true);
  await emitOverloadAlert(page, '2026-12-07');
  await expect(page.getByRole('heading', { name: '2026년 12월' })).toBeVisible();
  await expect(page.locator('[data-day="2026-12-07"]')).toBeFocused();
  await expect(views(page)).toHaveCount(0);
  expect(await calls(page, 'planner_term_overview')).toEqual([]);
});

test('without the calendar an alert only brings the window forward', async ({ page }) => {
  await setUp(page, {}, { calendar: false });
  await expect.poll(() => overloadAlertListening(page)).toBe(true);
  await emitOverloadAlert(page, '2026-12-07');
  await page.waitForTimeout(200);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await expect(page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '캘린더', exact: true })).toHaveCount(0);
});

test('with 학기 off the calendar shows the month alone', async ({ page }) => {
  await setUp(page, { semester: false });
  await navigate(page, '캘린더');
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toBeVisible();
  await expect(views(page)).toHaveCount(0);
  expect(await calls(page, 'planner_get_semester_settings')).toEqual([]);
});

test('a failed read says so and reads again on 다시 시도', async ({ page }) => {
  await setUp(page);
  await failPlannerNext(page, 'planner_term_overview', { code: 'internal_error', message: '로컬 저장소에 접근할 수 없습니다.', issues: [] });
  await navigate(page, '캘린더');
  await views(page).getByRole('button', { name: '학기', exact: true }).click();
  const alert = page.getByRole('alert');
  await expect(alert).toContainText('학기 보기를 불러오지 못했습니다. 로컬 저장소에 접근할 수 없습니다.');
  await alert.getByRole('button', { name: '다시 시도' }).click();
  await expect(weeks(page)).toHaveCount(5);
  await expect(alert).toHaveCount(0);
});

test('at 640 px each week stacks its parts and nothing scrolls sideways', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await setUp(page);
  await openTerm(page);
  await expect(views(page)).toBeInViewport();
  await expect(page.getByRole('checkbox', { name: '과부하 주 알림', exact: true })).toBeInViewport();
  const now = row(page, '2026-11-23');
  await now.scrollIntoViewIfNeeded();
  const [name, bar, summary] = await Promise.all(['.term-week-name', '.term-meter', '.term-week-summary'].map((part) => now.locator(part).boundingBox()));
  expect(name && bar && summary).toBeTruthy();
  expect(bar!.y).toBeGreaterThanOrEqual(name!.y + name!.height - 1);
  expect(summary!.y).toBeGreaterThanOrEqual(bar!.y + bar!.height - 1);
  expect(Math.abs(bar!.x - name!.x)).toBeLessThan(2);
  const list = await weeks(page).nth(0).boundingBox();
  const second = await weeks(page).nth(1).boundingBox();
  expect(second!.y).toBeGreaterThanOrEqual(list!.y + list!.height - 1);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
  expect(await page.evaluate(() => { const view = document.querySelector('.term-overview')!; return view.scrollWidth <= view.clientWidth; })).toBe(true);
});
