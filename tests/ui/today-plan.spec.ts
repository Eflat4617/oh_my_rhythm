import { expect, test, type Page } from '@playwright/test';
import { dialogMessages, mockDesktop, navigate } from './fixture';
import {
  changePlannerAvailability, changePlannerTask, emitBlockReminder, failPlannerNext, mockPlanner, plannerAvailability, plannerBlock, plannerFocusState,
  plannerPlanState, plannerProposalState, plannerSession, plannerTask,
} from './planner-fixture';
import type { PlannerBlock, PlannerPlan, PlannerTask } from '../../src/lib/types';

// 오늘의 블록 (TodayPlan.svelte): the top of Today's week pane while 계획 is on,
// read from planner_today. Only the IPC boundary is mocked (planner-fixture.ts).
// It is Tuesday 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
// Seoul wall time of 2026-11-24 (or another day) as an instant.
const at = (time: string, date = '2026-11-24') => new Date(`${date}T${time}:00+09:00`).toISOString();
const PLAN = id(0xd1);
const block = (n: number, taskId: string, start: string, end: string, overrides: Partial<PlannerBlock> = {}) =>
  ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd2), task_id: taskId, start_at: start, end_at: end, ...overrides }), plan_id: PLAN });
// An approved plan of the named tasks; the day reads its blocks.
const plan = (taskIds: string[]): PlannerPlan => ({
  id: PLAN, scope: { task_ids: taskIds }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
  horizon: { start: at('09:00'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 4,
  created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
});
const limit = (minutes: number) => plannerAvailability({ prefs: { ...plannerAvailability().prefs, max_daily_focus_min: minutes } });

// Four blocks today, the first finished (the other three show), and one tomorrow, of two tasks.
const research = task(1, '자료 조사', { due_at: at('17:45'), splittable: true });
const draft = task(2, '초안 쓰기', { due_at: at('18:00', '2026-11-26') });
const day = [
  block(0xb1, research.id, at('09:00'), at('10:00'), { status: 'done', version: 2 }),
  block(0xb2, draft.id, at('11:00'), at('12:30'), { locked: true, version: 2 }),
  block(0xb3, research.id, at('14:00'), at('17:00')),
  block(0xb4, draft.id, at('17:30'), at('18:00')),
  block(0xb5, draft.id, at('09:00', '2026-11-25'), at('10:00', '2026-11-25')),
];

const pane = (page: Page) => page.getByRole('region', { name: '오늘의 블록', exact: true });
const rows = (page: Page) => pane(page).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
const row = (page: Page, n: number) => page.locator(`#today-block-row-${id(n)}`);
const popover = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

test('오늘 heads the week pane with the day\'s blocks still to do and the slack', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: limit(480), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');

  // Above 앞으로 7일 in the same pane; the slack is the tightest due's: 자료 조사 ends at 17:00, due 17:45.
  const aside = page.getByRole('complementary', { name: '앞으로 7일', exact: true });
  await expect(aside.getByRole('heading', { level: 2 })).toHaveText(['오늘의 블록', '앞으로 7일']);
  await expect(pane(page).locator('.pane-note')).toHaveText('여유 45분');
  await expect(pane(page).getByRole('list', { name: '오늘 일정의 위험' })).toHaveCount(0);
  // The finished 9:00 block is not a row; the pane counts it (DECISIONS D36).
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:30 초안 쓰기', '오후 2:00–5:00 자료 조사', '오후 5:30–6:00 초안 쓰기']);
  await expect(rows(page).locator('.event-meta')).toHaveText(['예정 · 1시간 30분 · 잠금', '예정 · 3시간', '예정 · 30분']);
  await expect(row(page, 0xb1)).toHaveCount(0);
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');

  // A row opens what can be done with its block.
  await row(page, 0xb3).click();
  const later = popover(page, '자료 조사 블록');
  await expect(later).toBeVisible();
  await expect(later).toContainText('오늘 오후 2:00–5:00 · 3시간 · 예정');
  await expect(later.getByRole('button', { name: '집중 시작' })).toBeFocused();
  await expect(later.getByRole('button', { name: '잠그기' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(later).toBeHidden();
  await expect(row(page, 0xb3)).toBeFocused();

  // The day is read again when the window comes back: at 11:05 the 11:00 block is under way and can no longer be unlocked.
  await page.clock.setFixedTime(new Date('2026-11-24T11:05:00+09:00'));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('지금 · 1시간 30분 · 잠금');
  await row(page, 0xb2).click();
  const now = popover(page, '초안 쓰기 블록');
  await expect(now.getByRole('button', { name: '집중 시작' })).toBeVisible();
  await expect(now.getByRole('button', { name: '잠금 풀기' })).toHaveCount(0);
  await page.keyboard.press('Escape');

  // 12-hour and 24-hour time both follow the setting.
  await navigate(page, '설정');
  await page.getByRole('button', { name: '일반', exact: true }).click();
  await page.getByRole('group', { name: '시간 표시' }).getByRole('button', { name: '24시간' }).click();
  await navigate(page, '오늘');
  await expect(rows(page).locator('.event-title')).toHaveText(['11:00–12:30 초안 쓰기', '14:00–17:00 자료 조사', '17:30–18:00 초안 쓰기']);
  expect(await dialogMessages(page)).toEqual([]);
});

test('a block starts focus or is locked from its popover, and a refusal is read again', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: limit(480), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);

  // 집중 시작 starts a session on the block now and opens the focus page (focus.spec.ts). The popover moves focus to it once open.
  await row(page, 0xb3).click();
  await expect(popover(page, '자료 조사 블록').getByRole('button', { name: '집중 시작' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  await expect(page.locator('.focus-session').getByRole('heading', { level: 2 })).toHaveText('자료 조사');
  expect(await calls(page, 'planner_start_session')).toEqual([{ session: { task_id: research.id, block_id: id(0xb3) } }]);
  const { sessions: [session] } = await plannerFocusState(page);
  expect([session.state, session.block_id, session.started_at]).toEqual(['active', id(0xb3), '2026-11-24T01:00:00.000Z']);

  // Back on 오늘, the block says it is being focused; a second session while one is active is refused in the backend's words.
  await navigate(page, '오늘');
  await expect(rows(page)).toHaveCount(3);
  await expect(rows(page).nth(1).locator('.event-meta')).toHaveText('집중 중 · 3시간');
  await row(page, 0xb2).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '집중 시작' }).click();
  await expect(pane(page).getByRole('alert')).toHaveText('이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.');
  expect((await plannerFocusState(page)).sessions).toHaveLength(1);

  // Locking writes against the block's version and says what it keeps.
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '잠그기' }).click();
  await expect(pane(page).getByRole('status')).toHaveText('블록을 잠갔습니다. 일정안을 다시 만들어도 이 시간은 그대로 남습니다.');
  await expect(pane(page).getByRole('alert')).toHaveCount(0);
  await expect(rows(page).nth(1).locator('.event-meta')).toHaveText('집중 중 · 3시간 · 잠금');
  expect(await calls(page, 'planner_set_block_lock')).toEqual([{ id: id(0xb3), locked: true, expectedVersion: 1 }]);

  // A block changed elsewhere meanwhile: the day is read again and the pane says so.
  await failPlannerNext(page, 'planner_set_block_lock', { code: 'version_conflict', message: '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.', issues: [] });
  const reads = (await calls(page, 'planner_today')).length;
  await row(page, 0xb2).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '잠금 풀기' }).click();
  await expect(pane(page).getByRole('alert')).toHaveText('그사이 다른 곳에서 블록이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect.poll(async () => (await calls(page, 'planner_today')).length).toBeGreaterThan(reads);
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('예정 · 1시간 30분 · 잠금');
  // Then it goes through.
  await row(page, 0xb2).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '잠금 풀기' }).click();
  await expect(pane(page).getByRole('status')).toHaveText('블록 잠금을 풀었습니다.');
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('예정 · 1시간 30분');
});

test('the blocks of every plan in force share the day by start, and the slack and risk span them all', async ({ page }) => {
  // Two goals planned one by one (DECISIONS D33). 초안 쓰기's plan changed last, yet 자료 조사's plan still shows its
  // blocks, and its overdue 신청서 still counts.
  const form = task(4, '신청서', { due_at: at('18:00', '2026-11-23') });
  const SECOND = id(0xd3);
  const second: PlannerPlan = { ...plan([draft.id]), id: SECOND, current_version_id: id(0xd4), version: 2, updated_at: '2026-11-23T02:00:00.000Z' };
  const secondBlock = (n: number, taskId: string, start: string, end: string) =>
    ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd4), task_id: taskId, start_at: start, end_at: end }), plan_id: SECOND });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [research, draft, form], availability: limit(480), plans: [plan([research.id, form.id]), second],
    blocks: [
      block(0xb1, research.id, at('09:00'), at('10:00'), { status: 'done', version: 2 }),
      secondBlock(0xc1, draft.id, at('11:00'), at('12:30')),
      block(0xb3, research.id, at('14:00'), at('17:00')),
      secondBlock(0xc2, draft.id, at('17:30'), at('18:00')),
    ],
  });
  await page.goto('/');

  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:30 초안 쓰기', '오후 2:00–5:00 자료 조사', '오후 5:30–6:00 초안 쓰기']);
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');
  await expect(pane(page).locator('.pane-note')).toHaveText('마감 위험 · 여유 −16시간');
  await expect(pane(page).getByRole('list', { name: '오늘 일정의 위험' }).locator('li')).toHaveText([
    '“신청서” 할 일의 마감이 지났습니다.', '마감까지 시간이 16시간 모자랍니다.',
  ]);

  // Each block names its own plan and that plan's version, which a proposal of the block expects.
  const read = () => page.evaluate(() => (window as any).__plannerFixture.invoke('planner_today', {}, [{ id: 'planner', enabled: true }]));
  const first = { id: PLAN, version: 4 };
  let day = await read();
  expect(day.plans).toEqual([first, { id: SECOND, version: 2 }]);
  expect(day.blocks.map((line: any) => [line.id, line.plan])).toEqual([
    [id(0xc1), { id: SECOND, version: 2 }], [id(0xb3), first], [id(0xc2), { id: SECOND, version: 2 }],
  ]);
  expect([day.done_count, day.more_count]).toEqual([1, 0]);

  // Locking a block of the second plan moves that plan's version only.
  await row(page, 0xc1).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '잠그기' }).click();
  await expect(pane(page).getByRole('status')).toHaveText('블록을 잠갔습니다. 일정안을 다시 만들어도 이 시간은 그대로 남습니다.');
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('예정 · 1시간 30분 · 잠금');
  day = await read();
  expect(day.plans).toEqual([first, { id: SECOND, version: 3 }]);
  expect(day.blocks.map((line: any) => line.plan.version)).toEqual([3, 4, 3]);
});

test('the day shows its blocks still to do first and counts the finished ones and the rest', async ({ page }) => {
  // DECISIONS D36: two plans' blocks today. One finished this morning, one ahead of its time; one ended unfinished.
  const form = task(4, '신청서', { due_at: at('18:00', '2026-11-27') });
  const SECOND = id(0xd3);
  const second: PlannerPlan = { ...plan([form.id]), id: SECOND, current_version_id: id(0xd4), version: 2 };
  const secondBlock = (n: number, start: string, end: string) =>
    ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd4), task_id: form.id, start_at: start, end_at: end }), plan_id: SECOND });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [research, draft, form], availability: limit(480), plans: [plan([research.id, draft.id]), second],
    blocks: [
      block(0xb1, research.id, at('08:00'), at('09:00'), { status: 'done', version: 2 }),
      secondBlock(0xc1, at('09:00'), at('09:30')),
      block(0xb2, draft.id, at('09:30'), at('10:30')),
      secondBlock(0xc2, at('11:00'), at('11:30')),
      block(0xb3, research.id, at('13:00'), at('14:00'), { status: 'done', version: 2 }),
      block(0xb4, draft.id, at('15:00'), at('16:00')),
      secondBlock(0xc3, at('16:30'), at('17:00')),
    ],
  });
  await page.goto('/');

  // The block under way first, then the next ones whatever their plan; one more is left and two are finished.
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 9:30–10:30 초안 쓰기', '오전 11:00–11:30 신청서', '오후 3:00–4:00 초안 쓰기']);
  await expect(rows(page).locator('.event-meta')).toHaveText(['지금 · 1시간', '예정 · 30분', '예정 · 1시간']);
  await expect(pane(page).locator('.today-counts')).toHaveText('외 1개 · 오늘 끝낸 블록 2개');

  // At 15:10 the block under way and the other plan's last one are left.
  await page.clock.setFixedTime(new Date('2026-11-24T15:10:00+09:00'));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(rows(page).locator('.event-title')).toHaveText(['오후 3:00–4:00 초안 쓰기', '오후 4:30–5:00 신청서']);
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 2개');

  // After the last one nothing is left, and the day still says what it finished.
  await page.clock.setFixedTime(new Date('2026-11-24T17:00:00+09:00'));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(rows(page)).toHaveCount(0);
  await expect(pane(page)).toContainText('오늘 남은 블록이 없습니다');
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 2개');
  await expect(pane(page).getByRole('button', { name: '계획 세우기' })).toHaveCount(0);
});

test('a block finished ahead of its time stays finished when another block of its plan changes', async ({ page }) => {
  // DECISIONS D35: 자료 조사's 14:00 block was finished by a focus this morning, before it started.
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])],
    blocks: [
      block(0xb2, draft.id, at('11:00'), at('12:30')),
      block(0xb3, research.id, at('14:00'), at('15:00'), { status: 'done', version: 2 }),
      block(0xb4, draft.id, at('15:30'), at('16:30')),
    ],
  });
  await page.goto('/');
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:30 초안 쓰기', '오후 3:30–4:30 초안 쓰기']);
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');

  await row(page, 0xb4).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '줄이기' }).click();
  const dialog = proposal(page, '블록 줄이기');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('status')).toHaveText('‘초안 쓰기’ 블록을 30분으로 줄였습니다.');
  // The finished block is the same row, still done, and no planned block took its time.
  const state = await plannerPlanState(page);
  const finished = state.blocks.find((line) => line.id === id(0xb3));
  expect([finished?.status, finished?.version]).toEqual(['done', 2]);
  expect(state.blocks.filter((line) => line.status === 'planned' && line.start_at < at('15:00') && line.end_at > at('14:00'))).toEqual([]);
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:30 초안 쓰기', '오후 3:30–4:00 초안 쓰기']);
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');
});

test('a negative slack says 마감 위험 in words, with each reason', async ({ page }) => {
  // 발표 자료 is due at 10:30 but its block ends at 12:00; 신청서 was due yesterday; the hour left today passes a 30-minute limit.
  const slides = task(3, '발표 자료', { due_at: at('10:30') });
  const form = task(4, '신청서', { due_at: at('18:00', '2026-11-23') });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [slides, form], availability: limit(30), plans: [plan([slides.id, form.id])],
    blocks: [block(0xb6, slides.id, at('11:00'), at('12:00'))],
  });
  await page.goto('/');

  await expect(pane(page).locator('.pane-note')).toHaveText('마감 위험 · 여유 −16시간');
  await expect(pane(page).getByRole('list', { name: '오늘 일정의 위험' }).locator('li')).toHaveText([
    '“신청서” 할 일의 마감이 지났습니다.', '마감까지 시간이 16시간 모자랍니다.', '오늘 남은 블록(1시간)이 하루 집중 한도를 넘습니다.',
  ]);

  // With 신청서 done elsewhere the tightest due is 발표 자료's, an hour and a half short.
  await changePlannerTask(page, form.id, { status: 'done' });
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(pane(page).locator('.pane-note')).toHaveText('마감 위험 · 여유 −1시간 30분');
  await expect(pane(page).getByRole('list', { name: '오늘 일정의 위험' }).locator('li')).toHaveText([
    '마감까지 시간이 1시간 30분 모자랍니다.', '오늘 남은 블록(1시간)이 하루 집중 한도를 넘습니다.',
  ]);
});

test('a day without blocks says so and offers 계획 세우기; without 앞으로 7일 the pane holds it alone', async ({ page }) => {
  // Nothing else on 오늘: the planner alone still fills it, so the blank state does not show.
  await mockDesktop(page, { extensions: { planner: true, week: false, recommendations: false } });
  await mockPlanner(page);
  await page.goto('/');

  const aside = page.getByRole('complementary', { name: '오늘의 블록', exact: true });
  await expect(aside).toBeVisible();
  await expect(aside.getByRole('heading', { level: 2 })).toHaveText(['오늘의 블록']);
  await expect(page.getByRole('heading', { name: '오늘을 채울 확장 기능을 켜 보세요' })).toHaveCount(0);
  await expect(page.locator('main')).toHaveClass(/with-week-pane/);
  await expect(pane(page)).toContainText('오늘 잡힌 블록이 없습니다');
  await expect(pane(page).locator('.pane-note')).toHaveCount(0);
  await pane(page).getByRole('button', { name: '계획 세우기' }).click();
  const dialog = page.getByRole('dialog', { name: '계획 세우기', exact: true });
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('');
  await dialog.getByRole('button', { name: '닫기' }).click();
  await expect(dialog).toHaveCount(0);
  expect(await dialogMessages(page)).toEqual([]);
});

test('without the planner 오늘 has no blocks and never reads the day', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: false } });
  await mockPlanner(page);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '앞으로 7일', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: '오늘의 블록', exact: true })).toHaveCount(0);
  expect(await calls(page, 'planner_today')).toEqual([]);
});

test('a schedule approved from the empty pane shows on 오늘 once the dialog closes', async ({ page }) => {
  const mornings = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '12:00', kind: 'work' as const })) });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: mornings });
  await page.goto('/');
  await expect(pane(page)).toContainText('오늘 잡힌 블록이 없습니다');

  // 과제 → 계획 → 오늘: the intake, its draft approved as made, the first candidate approved.
  await pane(page).getByRole('button', { name: '계획 세우기' }).click();
  const dialog = page.getByRole('dialog', { name: '계획 세우기', exact: true });
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByLabel('마감 날짜 (선택)').fill('2026-12-01');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await dialog.getByRole('button', { name: '닫기' }).click();
  await expect(dialog).toHaveCount(0);

  // The pane read the day again when the schedule was approved: today's two blocks, the first under way.
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 10:00–11:00 작업 환경과 자료 준비하기', '오전 11:10–오후 12:00 기말 보고서']);
  await expect(rows(page).locator('.event-meta')).toHaveText(['지금 · 1시간', '예정 · 50분']);
  // The due (the whole of 12월 1일) is more than seven days ahead, so no slack counts yet.
  await expect(pane(page).locator('.pane-note')).toHaveCount(0);
});

test('below 1100 px the blocks follow the picks in the one column', async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 900 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: limit(480), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);

  const aside = page.locator('.week-pane');
  expect(await aside.evaluate((node) => getComputedStyle(node).position)).toBe('static');
  const picks = await page.getByRole('region', { name: '오늘의 추천' }).boundingBox();
  const blocks = await pane(page).boundingBox();
  const week = await page.getByRole('heading', { name: '앞으로 7일', exact: true }).boundingBox();
  const main = await page.locator('main').boundingBox();
  expect(blocks!.y).toBeGreaterThan(picks!.y + picks!.height - 1);
  expect(week!.y).toBeGreaterThan(blocks!.y + blocks!.height - 1);
  expect(blocks!.x + blocks!.width).toBeLessThanOrEqual(main!.x + main!.width);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
  // The popover still opens beside its row, inside the window.
  await row(page, 0xb3).click();
  const panel = await popover(page, '자료 조사 블록').boundingBox();
  expect(panel!.x).toBeGreaterThanOrEqual(0);
  expect(panel!.x + panel!.width).toBeLessThanOrEqual(1000);
});

// ---- 줄이기·옮기기 (TodayProposal.svelte): a proposal against the version of the block's plan, previewed, then approved ----

// Weekdays 09:00–18:00 in Seoul, eight hours a day.
const hours = (minutes = 480) => plannerAvailability({
  rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })),
  prefs: { ...plannerAvailability().prefs, max_daily_focus_min: minutes },
});
const proposal = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const changes = (page: Page, name: string) => proposal(page, name).getByRole('list', { name: '바뀌는 블록', exact: true }).locator(':scope > li');
// Another device's write, straight to the mocked backend.
const elsewhere = (page: Page, command: string, args: Record<string, unknown>) =>
  page.evaluate(({ command, args }) => (window as any).__plannerFixture.invoke(command, args, [{ id: 'planner', enabled: true }]), { command, args });

test('a block is shortened through a preview, and the approval writes the plan\'s next version', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);

  // A block not yet started, unlocked, offers both changes; a locked one neither.
  await row(page, 0xb2).click();
  await expect(popover(page, '초안 쓰기 블록').getByRole('button')).toHaveText(['집중 시작', '잠금 풀기']);
  await page.keyboard.press('Escape');
  await row(page, 0xb3).click();
  const later = popover(page, '자료 조사 블록');
  await expect(later.getByRole('button')).toHaveText(['집중 시작', '잠그기', '줄이기', '옮기기']);
  await later.getByRole('button', { name: '줄이기' }).click();
  await expect(later).toBeHidden();

  // Half an hour off by default; nothing is stored before 미리 보기.
  const dialog = proposal(page, '블록 줄이기');
  await expect(dialog.locator('.proposal-block')).toHaveText('자료 조사 오늘 오후 2:00–5:00 · 3시간');
  const length = dialog.getByRole('combobox', { name: '줄인 뒤 길이' });
  await expect(length).toBeFocused();
  await expect(length.locator('option:checked')).toHaveText('2시간 30분 · 30분 줄임');
  // Down to the task's shortest session (30 minutes without its own).
  await expect(length.locator('option')).toHaveCount(30);
  await expect(length.locator('option').last()).toHaveText('30분 · 2시간 30분 줄임');
  await length.selectOption({ label: '1시간 30분 · 1시간 30분 줄임' });
  expect(await calls(page, 'planner_shrink_today')).toEqual([]);

  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  await expect(changes(page, '블록 줄이기')).toHaveText(['자료 조사 지금 오늘 오후 2:00–5:00 · 3시간 바꾼 뒤 오늘 오후 2:00–3:30 · 1시간 30분']);
  expect(await calls(page, 'planner_shrink_today')).toEqual([{ shrink: { date: '2026-11-24', block_id: id(0xb3), target_min: 90 }, expectedVersion: 4 }]);
  // The proposal changes nothing until it is approved.
  let state = await plannerPlanState(page);
  expect(state.plans[0].version).toBe(4);
  expect(state.blocks.every((line) => line.status !== 'superseded')).toBe(true);

  // 다시 고르기 goes back with the choice kept; the same proposal is made again.
  await dialog.getByRole('button', { name: '다시 고르기' }).click();
  await expect(length).toBeFocused();
  await expect(length).toHaveValue('90');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('status')).toHaveText('‘자료 조사’ 블록을 1시간 30분으로 줄였습니다.');
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:30 초안 쓰기', '오후 2:00–3:30 자료 조사', '오후 5:30–6:00 초안 쓰기']);
  await expect(rows(page).nth(1).locator('.event-meta')).toHaveText('예정 · 1시간 30분');
  // The changed block is a new row now, and takes focus.
  await expect(rows(page).nth(1)).toBeFocused();
  await expect(row(page, 0xb3)).toHaveCount(0);

  const [, made] = await plannerProposalState(page);
  expect(await calls(page, 'planner_approve_today_proposal')).toEqual([{ id: made.id, availabilityVersion: 1 }]);
  expect(made.state).toBe('approved');
  // One version more; the later unlocked blocks were written again as new rows, the started and the locked ones stay.
  state = await plannerPlanState(page);
  expect(state.plans[0].version).toBe(5);
  const statusOf = (n: number) => state.blocks.find((line) => line.id === id(n))?.status;
  expect([0xb1, 0xb2, 0xb3, 0xb4, 0xb5].map(statusOf)).toEqual(['done', 'planned', 'superseded', 'superseded', 'superseded']);
  expect(state.blocks.filter((line) => line.status === 'planned' && line.plan_version_id === state.plans[0].current_version_id)
    .map((line) => [line.start_at, line.end_at])).toEqual([[at('14:00'), at('15:30')], [at('17:30'), at('18:00')], [at('09:00', '2026-11-25'), at('10:00', '2026-11-25')]]);
});

test('a task done in one go is shortened where the scheduler split it, and told the way out where it is one block', async ({ page }) => {
  // 초안 쓰기 is done in one go but its time is over two blocks; 신청서 has its one.
  const form = task(4, '신청서', { due_at: at('18:00', '2026-11-27') });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [draft, form], availability: hours(), plans: [plan([draft.id, form.id])],
    blocks: [
      block(0xb7, draft.id, at('15:00'), at('16:00')),
      block(0xb8, form.id, at('16:15'), at('17:15')),
      block(0xb5, draft.id, at('09:00', '2026-11-25'), at('10:00', '2026-11-25')),
    ],
  });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(2);

  // Down to the half-hour sessions the scheduler would split it into; the backend keeps 신청서's hour whole and the dialog says how to allow it.
  await row(page, 0xb8).click();
  await popover(page, '신청서 블록').getByRole('button', { name: '줄이기' }).click();
  const dialog = proposal(page, '블록 줄이기');
  const length = dialog.getByRole('combobox', { name: '줄인 뒤 길이' });
  await expect(length).toBeFocused();
  await expect(length.locator('option')).toHaveText(['55분 · 5분 줄임', '50분 · 10분 줄임', '45분 · 15분 줄임', '40분 · 20분 줄임', '35분 · 25분 줄임', '30분 · 30분 줄임']);
  await expect(length.locator('option:checked')).toHaveText('30분 · 30분 줄임');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('이렇게 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다른 길이나 날짜를 골라 주세요.');
  await expect(dialog.getByRole('list', { name: '맞지 않는 조건' }).locator('li')).toHaveText(['나눌 수 없는 “신청서” 할 일은 1시간짜리 블록 하나로 넣어야 합니다.']);
  await expect(dialog).toContainText('할 일의 자세히에서 ‘여러 번에 나눠서 해도 됨’을 켜면 이 할 일의 블록을 줄일 수 있습니다.');
  expect(await calls(page, 'planner_shrink_today')).toEqual([{ shrink: { date: '2026-11-24', block_id: id(0xb8), target_min: 30 }, expectedVersion: 4 }]);
  expect(await plannerProposalState(page)).toEqual([]);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(row(page, 0xb8)).toBeFocused();

  // A block of 초안 쓰기 changes length like a split task's: no hint, and the change is approved.
  await row(page, 0xb7).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '줄이기' }).click();
  await length.selectOption({ label: '45분 · 15분 줄임' });
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  await expect(changes(page, '블록 줄이기')).toHaveText(['초안 쓰기 지금 오늘 오후 3:00–4:00 · 1시간 바꾼 뒤 오늘 오후 3:00–3:45 · 45분']);
  await expect(dialog).not.toContainText('여러 번에 나눠서');
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('status')).toHaveText('‘초안 쓰기’ 블록을 45분으로 줄였습니다.');
  await expect(rows(page).locator('.event-title')).toHaveText(['오후 3:00–3:45 초안 쓰기', '오후 4:15–5:15 신청서']);
});

test('moving blocks of one plan takes the nearest times that keep the daily limit, or a chosen day', async ({ page }) => {
  // Two blocks of one plan and one of another today, under a two-hour limit.
  const form = task(4, '신청서', { due_at: at('18:00', '2026-11-27') });
  const SECOND = id(0xd3);
  const second: PlannerPlan = { ...plan([form.id]), id: SECOND, current_version_id: id(0xd4), version: 2 };
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [research, draft, form], availability: hours(120), plans: [plan([research.id, draft.id]), second],
    blocks: [
      block(0xb6, research.id, at('13:00'), at('14:00')),
      block(0xb7, draft.id, at('15:00'), at('16:00')),
      { ...plannerBlock({ id: id(0xc1), plan_version_id: id(0xd4), task_id: form.id, start_at: at('16:30'), end_at: at('17:00') }), plan_id: SECOND },
      block(0xb5, draft.id, at('09:00', '2026-11-25'), at('10:00', '2026-11-25')),
    ],
  });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);

  await row(page, 0xb7).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '옮기기' }).click();
  const dialog = proposal(page, '블록 옮기기');
  // Only the blocks of the opening block's plan can go with it; it starts picked.
  const picks = dialog.getByRole('group', { name: '옮길 블록' }).getByRole('checkbox');
  await expect(picks).toHaveCount(2);
  await expect(dialog.getByRole('group', { name: '옮길 블록' }).locator('label')).toHaveText(['오후 1:00–2:00 자료 조사', '오후 3:00–4:00 초안 쓰기']);
  await expect(picks.nth(0)).toBeFocused();
  await expect(picks.nth(0)).not.toBeChecked();
  await expect(picks.nth(1)).toBeChecked();
  await expect(dialog).toContainText('다른 계획의 블록은 따로 옮겨 주세요.');
  await picks.nth(0).check();
  await expect(dialog.getByRole('radio', { name: '가장 가까운 빈 시간' })).toBeChecked();
  await expect(dialog.getByLabel('시작할 날짜')).toBeDisabled();

  // The nearest free times that keep the daily limit (DECISIONS D37): the first block stays today, the second would take
  // today past its two hours and goes to the first room tomorrow, after 초안 쓰기's own block there.
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  await expect(dialog.getByRole('alert')).toHaveCount(0);
  await expect(changes(page, '블록 옮기기')).toHaveText([
    '자료 조사 지금 오늘 오후 1:00–2:00 · 1시간 바꾼 뒤 오늘 오후 1:05–2:05 · 1시간',
    '초안 쓰기 지금 오늘 오후 3:00–4:00 · 1시간 바꾼 뒤 내일 오전 10:00–11:00 · 1시간',
  ]);
  expect(await calls(page, 'planner_reschedule_today')).toEqual([{ reschedule: { date: '2026-11-24', block_ids: [id(0xb6), id(0xb7)] }, expectedVersion: 4 }]);
  expect((await plannerProposalState(page)).map((item) => item.state)).toEqual(['pending']);

  // From a chosen day instead: whole days of the plan's horizon only, tomorrow by default.
  await dialog.getByRole('button', { name: '다시 고르기' }).click();
  await dialog.getByRole('radio', { name: '날짜를 정해서' }).check();
  const date = dialog.getByLabel('시작할 날짜');
  await expect(date).toBeEnabled();
  await expect(date).toHaveValue('2026-11-25');
  await expect(date).toHaveAttribute('min', '2026-11-25');
  await expect(date).toHaveAttribute('max', '2026-11-29');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  await expect(dialog.getByRole('alert')).toHaveCount(0);
  // Each block takes the first free time that day on that keeps the limit: tomorrow is full once the first one is there.
  await expect(changes(page, '블록 옮기기')).toHaveText([
    '자료 조사 지금 오늘 오후 1:00–2:00 · 1시간 바꾼 뒤 내일 오전 10:00–11:00 · 1시간',
    '초안 쓰기 지금 오늘 오후 3:00–4:00 · 1시간 바꾼 뒤 11월 26일 (목) 오전 9:00–10:00 · 1시간',
  ]);
  expect((await calls(page, 'planner_reschedule_today'))[1]).toEqual({ reschedule: { date: '2026-11-24', block_ids: [id(0xb6), id(0xb7)], to_date: '2026-11-25' }, expectedVersion: 4 });

  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('status')).toHaveText('블록 2개를 옮겼습니다.');
  await expect(rows(page).locator('.event-title')).toHaveText(['오후 4:30–5:00 신청서']);
  // Nothing changed stays on the pane: the heading takes focus. The other plan kept its version.
  await expect(page.getByRole('heading', { name: '오늘의 블록', exact: true })).toBeFocused();
  const { plans } = await plannerPlanState(page);
  expect(plans.map((item) => [item.id, item.version])).toEqual([[PLAN, 5], [SECOND, 2]]);
});

test('a proposal whose plan or hours moved is made again, and an expired one closes with the day read again', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '줄이기' }).click();
  const dialog = proposal(page, '블록 줄이기');
  const length = dialog.getByRole('combobox', { name: '줄인 뒤 길이' });
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(changes(page, '블록 줄이기')).toHaveCount(1);

  // Another device unlocks 초안 쓰기: the plan's version moved (412), so the approval is refused and the day read again.
  await elsewhere(page, 'planner_set_block_lock', { id: id(0xb2), locked: false, expectedVersion: 2 });
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('그사이 다른 곳에서 계획이 바뀌어 오늘을 다시 불러왔습니다. 확인한 뒤 다시 미리 보기를 눌러 주세요.');
  await expect(length).toBeFocused();
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('예정 · 1시간 30분');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(changes(page, '블록 줄이기')).toHaveCount(1);
  expect((await calls(page, 'planner_shrink_today')).map((call: any) => call.expectedVersion)).toEqual([4, 5]);

  // The hours changed since (412 availability_changed): made again, it carries the new hours' version.
  await changePlannerAvailability(page, { prefs: { ...hours().prefs, max_daily_focus_min: 420 } });
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('그사이 가용 시간이나 약속이 바뀌어 이 변경은 확정할 수 없습니다. 다시 미리 보기를 눌러 주세요.');
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(changes(page, '블록 줄이기')).toHaveCount(1);
  const made = await plannerProposalState(page);
  expect(made.map((item) => [item.availability_version, item.state])).toEqual([[1, 'pending'], [1, 'pending'], [2, 'pending']]);

  // A day and a minute later the proposal has expired; its block is no longer today's, so the dialog closes and the pane
  // says why. The new day's one block ended a minute ago, so nothing is left to do.
  await page.clock.setFixedTime(new Date('2026-11-25T10:01:00+09:00'));
  await dialog.getByRole('button', { name: '이대로 확정' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('alert')).toHaveText('만든 지 하루가 지난 제안입니다. 다시 제안해 주세요.');
  await expect(rows(page)).toHaveCount(0);
  await expect(pane(page)).toContainText('오늘 잡힌 블록이 없습니다');
  await expect(page.getByRole('heading', { name: '오늘의 블록', exact: true })).toBeFocused();
  expect((await plannerProposalState(page)).map((item) => item.state)).toEqual(['pending', 'pending', 'pending']);
  expect((await plannerPlanState(page)).plans[0].version).toBe(5);
});

test('a refused proposal of a block that started meanwhile closes the dialog; Escape closes it without a change', async ({ page }) => {
  // With the 17:30 block locked, 자료 조사's block is the only one of its plan on the pane that can move.
  const blocks = day.map((line) => (line.id === id(0xb4) ? { ...line, locked: true, version: 2 } : line));
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);

  // Escape (or 닫기) leaves without a change, back on the row.
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '옮기기' }).click();
  const dialog = proposal(page, '블록 옮기기');
  await expect(dialog.getByRole('radio', { name: '가장 가까운 빈 시간' })).toBeFocused();
  await expect(dialog.getByRole('group', { name: '옮길 블록' })).toHaveCount(0);
  await expect(dialog.locator('.proposal-block')).toHaveText('자료 조사 오늘 오후 2:00–5:00 · 3시간');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(row(page, 0xb3)).toBeFocused();
  expect(await calls(page, 'planner_reschedule_today')).toEqual([]);

  // It is 14:01 by the time 미리 보기 is pressed: the block has started, the refusal reads the day again and closes the dialog.
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '줄이기' }).click();
  await page.clock.setFixedTime(new Date('2026-11-24T14:01:00+09:00'));
  await proposal(page, '블록 줄이기').getByRole('button', { name: '미리 보기' }).click();
  await expect(proposal(page, '블록 줄이기')).toHaveCount(0);
  await expect(pane(page).getByRole('alert')).toHaveText('이미 시작한 블록은 바꿀 수 없습니다.');
  // The 11:00 block has ended by now and left the pane (DECISIONS D36).
  await expect(rows(page).nth(0).locator('.event-meta')).toHaveText('지금 · 3시간');
  await expect(row(page, 0xb3)).toBeFocused();
  // Started, it offers no change any more.
  await row(page, 0xb3).click();
  await expect(popover(page, '자료 조사 블록').getByRole('button')).toHaveText(['집중 시작']);
  expect(await plannerProposalState(page)).toEqual([]);
});

test('the block being focused says so and opens 집중; a clicked block reminder points at its row', async ({ page }) => {
  const session = plannerSession({ task_id: research.id, block_id: id(0xb3), started_at: at('09:50'), created_at: at('09:50'), updated_at: at('09:50'), focused_sec: 600 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks: day, sessions: [session] });
  await page.goto('/');
  await expect(rows(page).nth(1).locator('.event-meta')).toHaveText('집중 중 · 3시간');

  // Its popover opens 집중 on the session instead of starting another, and offers no change to a block in use.
  await row(page, 0xb3).click();
  const focused = popover(page, '자료 조사 블록');
  await expect(focused.getByRole('button')).toHaveText(['집중 화면 열기', '잠그기']);
  await expect(focused.getByRole('button', { name: '집중 화면 열기' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  await expect(page.locator('.focus-session').getByRole('heading', { level: 2 })).toHaveText('자료 조사');
  expect(await calls(page, 'planner_start_session')).toEqual([]);

  // A reminder of 초안 쓰기's block opens 오늘 with its row focused and marked until focus leaves it.
  await navigate(page, '할 일');
  await emitBlockReminder(page, id(0xb2));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await expect(row(page, 0xb2)).toBeFocused();
  await expect(row(page, 0xb2)).toHaveClass(/pointed/);
  await page.keyboard.press('Tab');
  await expect(row(page, 0xb2)).not.toHaveClass(/pointed/);

  // A finished one is not on the pane: it says so instead.
  await emitBlockReminder(page, id(0xb1));
  await expect(pane(page).getByRole('status')).toHaveText('알림을 보낸 블록은 여기 보이지 않습니다. 그사이 바뀌었거나 끝났거나, 남은 블록 세 개 뒤에 있을 수 있습니다.');
  await expect(pane(page).locator('.pointed')).toHaveCount(0);
});

// The real backend answers over IPC one message at a time: the click's read of the day and the pane's own first
// read, started together when the click opens 오늘 from another page, end apart (the Linux real-app check found it).
test('a block reminder clicked on another page points at its row once 오늘 has read the day', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks: day, delay: 60 });
  await page.goto('/');
  await expect(row(page, 0xb2)).toBeVisible();
  await navigate(page, '할 일');
  await emitBlockReminder(page, id(0xb2));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await expect(row(page, 0xb2)).toBeFocused();
  await expect(row(page, 0xb2)).toHaveClass(/pointed/);
});

test('the change dialog fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 420, height: 760 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [research, draft], availability: hours(), plans: [plan([research.id, draft.id])], blocks: day });
  await page.goto('/');
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '옮기기' }).click();
  const dialog = proposal(page, '블록 옮기기');
  await dialog.getByRole('radio', { name: '날짜를 정해서' }).check();
  await dialog.getByRole('button', { name: '미리 보기' }).click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  const box = await dialog.boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(420);
  expect(await dialog.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  await expect(dialog.getByRole('button', { name: '이대로 확정' })).toBeInViewport();
});
