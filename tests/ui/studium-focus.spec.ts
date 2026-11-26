import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate, openSettings, openStudium } from './fixture';
import { changeSessionElsewhere, emitOpenFocus, focusEventListeners, mockPlanner, plannerAvailability, plannerBlock, plannerFocusState, plannerSession, plannerTask } from './planner-fixture';
import type { PlannerBlock, PlannerPlan, PlannerTask, StudiumRoomState, StudiumSnapshot } from '../../src/lib/types';

// 열람실 × 집중 on screen (PHASE4-PLAN §2.3 and C24, DECISIONS D41): the 열람실
// choice 집중과 함께 쓰기 (StudiumView.svelte), 좌석 확인 and the display room's
// line in a block's popover (TodayPlan.svelte) and on 집중 (FocusView.svelte),
// and the focus row of the Studium mini window (StudiumMini.svelte), kept current
// by planner://session-changed. Nothing asks the school for seats until 좌석 확인
// (studium_start) is pressed. Only the IPC boundary is mocked (fixture.ts,
// planner-fixture.ts). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
const at = (time: string, date = '2026-11-24') => new Date(`${date}T${time}+09:00`).toISOString();
const PLAN = id(0xd1);
const block = (n: number, taskId: string, start: string, end: string, overrides: Partial<PlannerBlock> = {}) =>
  ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd2), task_id: taskId, start_at: start, end_at: end, ...overrides }), plan_id: PLAN });
const plan = (taskIds: string[]): PlannerPlan => ({
  id: PLAN, scope: { task_ids: taskIds }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
  horizon: { start: at('09:00:00'), end: at('23:00:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 4,
  created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
});

const research = task(1, '자료 조사', { due_at: at('18:00:00', '2026-11-26') });
const draft = task(2, '초안 쓰기', { due_at: at('18:00:00', '2026-11-27') });
const setup = (overrides: Parameters<typeof mockPlanner>[1] = {}) => ({
  tasks: [research, draft], availability: plannerAvailability(), plans: [plan([research.id, draft.id])],
  blocks: [block(0xb1, research.id, at('10:00:00'), at('11:30:00')), block(0xb2, draft.id, at('14:00:00'), at('15:00:00'))],
  estimates: { [research.id]: 90 }, ...overrides,
});
// A session that has focused since 09:30.
const running = plannerSession({ id: id(0xf1), task_id: research.id, block_id: id(0xb1), started_at: at('09:30:00'), created_at: at('09:30:00'), updated_at: at('09:30:00') });

// 로욜라 인벤툼 II (room 5, the fixture's display room) with 12 and 14 preferred.
const favorites = Object.fromEntries(['19', '5', '6', '11', '15', '16', '18'].map((room) => [room, room === '5' ? [12, 14] : []]));
const seats = (focus: boolean, extra: Partial<StudiumSnapshot> = {}): Partial<StudiumSnapshot> => ({ focus, favorites, ...extra });
const ready = (checked: string, source: string, open: number[]): StudiumRoomState => ({
  room_id: '5', status: 'ready', error: null, checked_at: at(checked),
  result: { total: 102, used: 102 - open.length, remaining: open.length, source_time: at(source), seat_numbers: open, source_url: 'https://libseat.sogang.ac.kr:444/SEAT/roomview5.asp?room_no=5', layout: null, layout_error: null },
});
const countOnly = (checked: string, source: string, remaining: number): StudiumRoomState => ({
  room_id: '5', status: 'count_only', error: '좌석 번호를 확인하지 못했습니다.', checked_at: at(checked),
  result: { total: 102, used: 102 - remaining, remaining, source_time: at(source), seat_numbers: null, source_url: 'https://libseat.sogang.ac.kr:444/SEAT/domian5.asp', layout: null, layout_error: null },
});
const finishCheck = (page: Page, results: StudiumRoomState[]) => page.evaluate((results) => (window as any).__fixture.finishStudiumCycle(results), results);
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const tick = (page: Page, time: string) => page.clock.setFixedTime(new Date(`2026-11-24T${time}+09:00`));

const row = (page: Page, n: number) => page.locator(`#today-block-row-${id(n)}`);
const popover = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const seatGroup = (scope: Page | ReturnType<Page['locator']>) => scope.getByRole('group', { name: '열람실 좌석', exact: true });
const timer = (page: Page) => page.getByRole('timer', { name: '집중한 시간' });
const focusRow = (page: Page) => page.locator('.sidebar .focus-row');
async function openBlock(page: Page, n: number, title: string) {
  await row(page, n).click();
  const dialog = popover(page, `${title} 블록`);
  await expect(dialog).toBeVisible();
  return dialog;
}
async function openMini(page: Page) {
  await page.goto('/?studium-mini=1');
  await expect(page.getByRole('heading', { name: 'Studium 미니 창', exact: true })).toBeVisible();
}
const noSchoolRequest = async (page: Page) => {
  expect(await callCount(page, 'studium_start')).toBe(0);
  expect(await callCount(page, 'studium_automatic_start')).toBe(0);
};

test('the 열람실 choice saves at once, shows only with the planner and checks no seats', async ({ page }) => {
  await mockDesktop(page, { extensions: { studium: true, planner: false } });
  await mockPlanner(page, setup());
  await openStudium(page);
  await expect(page.getByRole('heading', { name: '집중과 함께 쓰기', exact: true })).toHaveCount(0);

  // With the planner on the choice is there, off as on every profile.
  await openSettings(page, '확장 기능');
  await page.getByRole('switch', { name: '계획 사용 설정', exact: true }).click();
  await navigate(page, '열람실');
  await expect(page.getByRole('heading', { name: '확인할 열람실', exact: true })).toBeVisible();
  const choice = page.getByRole('checkbox', { name: '집중과 함께 쓰기', exact: true });
  await expect(choice).not.toBeChecked();
  await expect(choice).toHaveAccessibleDescription(/좌석 확인 버튼과 표시할 열람실의 결과/);

  await choice.click();
  await expect(page.locator('.live-status')).toHaveText('집중과 함께 쓰기를 켰습니다. 좌석은 확인하지 않았습니다.');
  await expect(choice).toBeChecked();
  await expect(choice).toBeFocused();
  expect(await calls(page, 'studium_save_focus')).toEqual([{ enabled: true }]);
  expect(await page.evaluate(() => (window as any).__fixture.studium.focus)).toBe(true);

  // A refused save says why and shows the saved choice again.
  await page.evaluate(() => { (window as any).__fixture.studiumSaveError = true; });
  await choice.click();
  await expect(page.getByRole('alert')).toHaveText('열람실 설정을 저장하지 못했습니다.');
  await expect(choice).toBeChecked();
  await page.evaluate(() => { (window as any).__fixture.studiumSaveError = false; });
  await choice.click();
  await expect(page.locator('.live-status')).toHaveText('집중과 함께 쓰기를 껐습니다.');
  await expect(choice).not.toBeChecked();
  expect(await calls(page, 'studium_save_focus')).toEqual([{ enabled: true }, { enabled: false }, { enabled: false }]);
  await noSchoolRequest(page);
});

test('a block\'s popover checks seats only when 좌석 확인 is pressed and shows the display room\'s line', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, studium: seats(true) });
  await mockPlanner(page, setup());
  await page.goto('/');
  const dialog = await openBlock(page, 0xb1, '자료 조사');
  const group = seatGroup(dialog);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 아직 확인하지 않았습니다');
  await expect(dialog.getByRole('button', { name: '집중 시작', exact: true })).toBeFocused();
  // Opening Today and the popover read the controller's memory only.
  expect(await callCount(page, 'studium_snapshot')).toBeGreaterThan(0);
  await noSchoolRequest(page);

  // The press is the one school request; the button keeps focus and waits while the check runs.
  const check = group.getByRole('button', { name: '좌석 확인', exact: true });
  await check.click();
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 좌석을 확인하는 중입니다…');
  await expect(check).toHaveAttribute('aria-disabled', 'true');
  await expect(check).toBeFocused();
  // A press while it runs does nothing (Playwright does not click an aria-disabled button; the keyboard can).
  await page.keyboard.press('Enter');
  expect(await callCount(page, 'studium_start')).toBe(1);
  await finishCheck(page, [ready('09:59:58', '09:59:00', [3, 14, 40])]);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오전 9:59 기준');
  await expect(check).not.toHaveAttribute('aria-disabled');
  await expect(dialog).toBeVisible();

  // A count-only result never speaks of preferred numbers; none free adds the count.
  await check.click();
  await finishCheck(page, [countOnly('10:00:00', '09:59:30', 23)]);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 빈 23석 · 오전 9:59 기준');
  await check.click();
  await finishCheck(page, [ready('10:00:00', '09:59:40', [1, 2])]);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 모두 사용 중 · 빈 2석 · 오전 9:59 기준');
  expect(await callCount(page, 'studium_start')).toBe(3);
  expect(await callCount(page, 'studium_automatic_start')).toBe(0);

  // A refused start is said in the popover; Escape returns to the row.
  await page.evaluate(() => { (window as any).__fixture.options.studiumStartError = true; });
  await check.click();
  await expect(group.getByRole('alert')).toHaveText('좌석 확인을 시작하지 못했습니다.');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(row(page, 0xb1)).toBeFocused();
});

test('without the choice a popover has no seat row until the choice turns on elsewhere', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, clockFormat: '24h', studium: seats(false, { results: [ready('09:59:58', '09:59:00', [14])] }) });
  await mockPlanner(page, setup());
  await page.goto('/');
  const dialog = await openBlock(page, 0xb1, '자료 조사');
  await expect(dialog.getByRole('button', { name: '집중 시작', exact: true })).toBeVisible();
  await expect(seatGroup(dialog)).toHaveCount(0);

  // The choice turned on elsewhere (the 열람실 page, studium://state-changed) brings the row.
  await page.evaluate(() => { const fixture = (window as any).__fixture; fixture.studium.focus = true; fixture.emitStudiumState(); });
  // In 24-hour time the source time follows the setting.
  await expect(seatGroup(dialog).getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 09:59 기준');
  await noSchoolRequest(page);
});

test('without studium neither the popover nor 집중 reads seats, whatever the saved choice', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: false }, studium: seats(true) });
  await mockPlanner(page, setup({ sessions: [plannerSession({ ...running, state: 'paused', version: 2 })] }));
  await page.goto('/');
  await expect(seatGroup(await openBlock(page, 0xb1, '자료 조사'))).toHaveCount(0);
  await page.keyboard.press('Escape');
  await focusRow(page).click();
  await expect(page.locator('.focus-session .focus-state')).toHaveText('일시정지');
  await expect(seatGroup(page.locator('.focus-session'))).toHaveCount(0);
  expect(await callCount(page, 'studium_snapshot')).toBe(0);
  await noSchoolRequest(page);
});

test('집중 follows a pause and resume from the mini window, holds 좌석 확인 and opens from the mini window', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, studium: seats(true, { results: [ready('09:40:30', '09:40:00', [12])] }) });
  await mockPlanner(page, setup());
  await page.goto('/');
  await expect.poll(async () => (await focusEventListeners(page)).session).toBe(1);
  const dialog = await openBlock(page, 0xb1, '자료 조사');
  await dialog.getByRole('button', { name: '집중 시작', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  const card = page.locator('.focus-session');
  await expect(card.locator('.focus-state')).toHaveText('집중 중');

  // An old result says how old it is; the press checks once.
  const group = seatGroup(card);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오전 9:40 기준 · 이전 조회');
  await noSchoolRequest(page);
  await group.getByRole('button', { name: '좌석 확인', exact: true }).click();
  await finishCheck(page, [ready('10:00:00', '09:59:50', [12, 14])]);
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 중 2석 빔 · 오전 9:59 기준');
  expect(await callCount(page, 'studium_start')).toBe(1);

  // The mini window pauses: the event alone moves the page and the row (no read of the session).
  const session = (await plannerFocusState(page)).sessions[0];
  const reads = await callCount(page, 'planner_active_session');
  await tick(page, '10:10:00');
  await expect(timer(page)).toHaveText('10:00');
  await changeSessionElsewhere(page, 'planner_pause_session', { id: session.id, expectedVersion: 1 });
  await expect(card.locator('.focus-state')).toHaveText('일시정지');
  await expect(page.getByRole('button', { name: '다시 시작', exact: true })).toBeVisible();
  await expect(focusRow(page)).toHaveAccessibleName('일시정지 · 자료 조사');
  await tick(page, '10:12:00');
  await expect(timer(page)).toHaveText('10:00');
  await changeSessionElsewhere(page, 'planner_resume_session', { id: session.id, expectedVersion: 2 });
  await expect(card.locator('.focus-state')).toHaveText('집중 중');
  await expect(focusRow(page)).toHaveAccessibleName('집중 중 · 자료 조사');
  expect(await callCount(page, 'planner_active_session')).toBe(reads);

  // This page's own pause comes back as an event before its answer; both agree.
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(card.locator('.focus-state')).toHaveText('일시정지');
  await expect(page.getByRole('button', { name: '다시 시작', exact: true })).toBeFocused();
  await expect(page.getByRole('alert')).toHaveCount(0);

  // The mini window's 집중 화면 열기 reaches this window from Today.
  await navigate(page, '오늘');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await emitOpenFocus(page);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  await expect(card.locator('.focus-state')).toHaveText('일시정지');

  // Finished elsewhere: the row reads the session again and goes.
  await changeSessionElsewhere(page, 'planner_complete_session', { id: session.id, expectedVersion: 4 });
  await expect(focusRow(page)).toHaveCount(0);
  expect(await callCount(page, 'planner_active_session')).toBeGreaterThan(reads);
  expect(await callCount(page, 'studium_start')).toBe(1);
  expect(await callCount(page, 'studium_automatic_start')).toBe(0);
});

test('the mini window shows the session\'s time, pauses and resumes it and follows events', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, studium: seats(true) });
  await mockPlanner(page, setup({ sessions: [running] }));
  await openMini(page);
  const focus = page.getByRole('region', { name: '자료 조사', exact: true });
  await expect(focus.locator('.focus-state')).toHaveText('집중 중');
  await expect(timer(page)).toHaveText('30:00');
  await tick(page, '10:00:05');
  await expect(timer(page)).toHaveText('30:05');

  // 일시정지 is the same button as 다시 시작 and keeps focus.
  await focus.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(focus.locator('.focus-state')).toHaveText('일시정지');
  await expect(focus.getByRole('button', { name: '다시 시작', exact: true })).toBeFocused();
  expect(await calls(page, 'planner_pause_session')).toEqual([{ id: running.id, expectedVersion: 1 }]);
  await tick(page, '10:03:00');
  await expect(timer(page)).toHaveText('30:05');

  // A resume from the main window arrives by event; no read of the session.
  const reads = await callCount(page, 'planner_active_session');
  await changeSessionElsewhere(page, 'planner_resume_session', { id: running.id, expectedVersion: 2 });
  await expect(focus.locator('.focus-state')).toHaveText('집중 중');
  await tick(page, '10:03:10');
  await expect(timer(page)).toHaveText('30:15');
  expect(await callCount(page, 'planner_active_session')).toBe(reads);

  // A stale pause is refused and read again.
  await changeSessionElsewhere(page, 'planner_pause_session', { id: running.id, expectedVersion: 3 });
  await expect(focus.locator('.focus-state')).toHaveText('일시정지');
  await page.evaluate(() => { const fixture = (window as any).__plannerFixture; fixture.failNext('planner_resume_session', { code: 'version_conflict', message: '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.', issues: [] }, 1); });
  await focus.getByRole('button', { name: '다시 시작', exact: true }).click();
  await expect(focus.getByRole('alert')).toHaveText('그사이 다른 곳에서 집중이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect.poll(() => callCount(page, 'planner_active_session')).toBeGreaterThan(reads);

  // 집중 화면 열기 asks the main window for the focus page; finishing stays there.
  await focus.getByRole('button', { name: '집중 화면 열기', exact: true }).click();
  expect(await calls(page, 'studium_mini_show_main')).toEqual([{ target: 'focus' }]);
  await expect(focus.getByRole('button', { name: '끝내기' })).toHaveCount(0);
  await expect(focus).toContainText('끝내기와 회고는 기본 창의 집중 화면에서 합니다.');

  // Finished in the main window: the mini window reads again and the row goes.
  await changeSessionElsewhere(page, 'planner_complete_session', { id: running.id, expectedVersion: 4 });
  await expect(focus).toHaveCount(0);
  await expect(page.getByRole('combobox', { name: '표시할 열람실', exact: true })).toBeVisible();
  await noSchoolRequest(page);
});

test('the mini window has no focus row without the choice or the planner, and the choice turning on reads it', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, studium: seats(false) });
  await mockPlanner(page, setup({ sessions: [running] }));
  await openMini(page);
  await expect(page.getByRole('combobox', { name: '표시할 열람실', exact: true })).toBeVisible();
  await expect(page.getByRole('timer')).toHaveCount(0);
  expect(await callCount(page, 'planner_active_session')).toBe(0);

  // The choice saved in the main window reaches the mini window by studium://state-changed.
  await page.evaluate(() => { const fixture = (window as any).__fixture; fixture.studium.focus = true; fixture.emitStudiumState(); });
  await expect(timer(page)).toHaveText('30:00');
  expect(await callCount(page, 'planner_active_session')).toBe(1);
  await page.evaluate(() => { const fixture = (window as any).__fixture; fixture.studium.focus = false; fixture.emitStudiumState(); });
  await expect(page.getByRole('timer')).toHaveCount(0);
  // Events without the choice are ignored.
  await changeSessionElsewhere(page, 'planner_pause_session', { id: running.id, expectedVersion: 1 });
  await expect(page.getByRole('timer')).toHaveCount(0);
  expect(await callCount(page, 'planner_active_session')).toBe(1);
  await noSchoolRequest(page);
});

test('the mini window without the planner shows no focus row', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: false, studium: true }, studium: seats(true) });
  await mockPlanner(page, setup({ sessions: [running] }));
  await openMini(page);
  await expect(page.getByRole('combobox', { name: '표시할 열람실', exact: true })).toBeVisible();
  await expect(page.getByRole('timer')).toHaveCount(0);
  expect(await callCount(page, 'planner_active_session')).toBe(0);
});

test('narrow windows keep the seat row and the mini focus row inside the window', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true, studium: true }, studium: seats(true, { results: [ready('09:59:58', '09:59:00', [3, 14, 40])] }) });
  await mockPlanner(page, setup({ sessions: [plannerSession({ ...running, state: 'paused', focused_sec: 600, paused_sec: 60, version: 2 })] }));
  await page.setViewportSize({ width: 640, height: 720 });
  await page.goto('/');
  const dialog = await openBlock(page, 0xb2, '초안 쓰기');
  const check = seatGroup(dialog).getByRole('button', { name: '좌석 확인', exact: true });
  await expect(check).toBeInViewport({ ratio: 1 });
  const box = await dialog.boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(640);
  expect(box!.y + box!.height).toBeLessThanOrEqual(720);
  // The row is part of the popover, not a panel of its own.
  const row = await seatGroup(dialog).boundingBox();
  expect(row!.x).toBeGreaterThanOrEqual(box!.x);
  expect(row!.x + row!.width).toBeLessThanOrEqual(box!.x + box!.width);
  expect(row!.y).toBeGreaterThanOrEqual(box!.y);
  expect(row!.y + row!.height).toBeLessThanOrEqual(box!.y + box!.height);
  expect(await seatGroup(dialog).evaluate((node) => getComputedStyle(node).position)).toBe('static');
  await page.keyboard.press('Escape');

  await focusRow(page).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  const group = seatGroup(page.locator('.focus-session'));
  await expect(group.getByRole('status')).toHaveText('로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오전 9:59 기준');
  await expect(group.getByRole('button', { name: '좌석 확인', exact: true })).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);

  // The mini window at its smallest width.
  await page.setViewportSize({ width: 300, height: 480 });
  await openMini(page);
  const focus = page.getByRole('region', { name: '자료 조사', exact: true });
  await expect(focus.locator('.focus-state')).toHaveText('일시정지');
  await expect(timer(page)).toHaveText('10:00');
  await expect(focus.getByRole('button', { name: '다시 시작', exact: true })).toBeInViewport({ ratio: 1 });
  await expect(focus.getByRole('button', { name: '집중 화면 열기', exact: true })).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  await noSchoolRequest(page);
});
