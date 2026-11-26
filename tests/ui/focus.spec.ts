import { expect, test, type Page } from '@playwright/test';
import { dialogMessages, mockDesktop, navigate, openSettings } from './fixture';
import { failPlannerNext, mockPlanner, plannerAvailability, plannerBlock, plannerFocusState, plannerSession, plannerTask } from './planner-fixture';
import type { PlannerBlock, PlannerPlan, PlannerTask, PlannerWorkSession } from '../../src/lib/types';

// 집중 (FocusView.svelte) and the sidebar's focus row (App.svelte): a session
// started from a block of 오늘의 블록, paused, resumed, finished and reviewed in
// one tap. Only the IPC boundary is mocked (planner-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone; a test moves the fixed time and
// the page's one-second tick picks it up.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
// Seoul wall time of 2026-11-24 (or another day) as an instant.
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
const day = [
  block(0xb1, research.id, at('10:00:00'), at('11:30:00')),
  block(0xb2, draft.id, at('14:00:00'), at('15:00:00')),
];
const setup = (overrides: Parameters<typeof mockPlanner>[1] = {}) => ({
  tasks: [research, draft], availability: plannerAvailability(), plans: [plan([research.id, draft.id])], blocks: day,
  estimates: { [research.id]: 90 }, ...overrides,
});

const row = (page: Page, n: number) => page.locator(`#today-block-row-${id(n)}`);
const popover = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const focusRow = (page: Page) => page.locator('.sidebar .focus-row');
const timer = (page: Page) => page.getByRole('timer', { name: '집중한 시간' });
const card = (page: Page) => page.locator('.focus-session');
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
// A write from elsewhere, behind the screen's back (another device once sync arrives).
const elsewhere = (page: Page, command: string, args: Record<string, unknown>) => page.evaluate(({ command, args }) =>
  (window as any).__plannerFixture.invoke(command, args, [{ id: 'planner', enabled: true }]), { command, args });
const tick = (page: Page, time: string) => page.clock.setFixedTime(new Date(`2026-11-24T${time}+09:00`));

async function startFocus(page: Page, n: number, title: string) {
  await row(page, n).click();
  await expect(popover(page, `${title} 블록`).getByRole('button', { name: '집중 시작' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
}

test('a block\'s focus runs on its own page: pause, resume, finish and a one-tap review', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await expect(focusRow(page)).toHaveCount(0);
  await startFocus(page, 0xb1, '자료 조사');

  // The page and the row count from the backend's seconds.
  await expect(card(page).getByRole('heading', { level: 2 })).toHaveText('자료 조사');
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await expect(card(page).locator('.focus-facts')).toHaveText('오전 10:00에 시작 · 블록 오전 10:00–11:30 (1시간 30분)');
  await expect(timer(page)).toHaveText('0:00');
  const sidebarRow = page.getByRole('navigation', { name: '기본 탐색' }).getByRole('button', { name: '집중 중 · 자료 조사', exact: true });
  await expect(sidebarRow).toHaveAttribute('aria-current', 'page');
  await tick(page, '10:25:07');
  await expect(timer(page)).toHaveText('25:07');
  await expect(focusRow(page).locator('.count')).toHaveText('25:07');

  // A pause stops the count; the same button resumes it.
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: '집중을' })).toHaveText('집중을 잠시 멈췄습니다. 멈춘 시간은 집중한 시간에 넣지 않습니다.');
  await expect(card(page).locator('.focus-state')).toHaveText('일시정지');
  await expect(page.getByRole('button', { name: '다시 시작', exact: true })).toBeFocused();
  await expect(page.getByRole('button', { name: '일시정지 · 자료 조사', exact: true })).toBeVisible();
  await tick(page, '10:35:07');
  await expect(card(page).locator('.focus-facts').nth(1)).toHaveText('쉰 시간 10분');
  await expect(timer(page)).toHaveText('25:07');
  await page.keyboard.press('Enter');
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await tick(page, '10:50:07');
  await expect(timer(page)).toHaveText('40:07');

  // 끝내기 marks the block done and asks how it went; the row leaves the sidebar.
  await page.getByRole('button', { name: '끝내기', exact: true }).click();
  await expect(page.getByRole('heading', { name: '이번 집중은 어땠나요?' })).toBeFocused();
  await expect(page.getByRole('status').filter({ hasText: '집중을' })).toHaveText('집중을 끝냈습니다. 블록을 완료로 표시했습니다.');
  await expect(card(page).locator('.focus-state')).toHaveText('끝남');
  await expect(card(page).locator('.focus-facts').first()).toHaveText('오전 10:00에 시작해 오전 10:50에 끝냄 · 블록 오전 10:00–11:30 (1시간 30분)');
  await expect(focusRow(page)).toHaveCount(0);
  await expect(page.getByRole('button', { name: '일시정지', exact: true })).toHaveCount(0);

  // Chips first, then one tap on the outcome saves the review.
  const reasons = page.getByRole('group', { name: '영향을 준 것 (선택)' });
  await expect(reasons.getByRole('button')).toHaveText(['집중이 흐트러짐', '방해받음', '생각보다 큼', '생각보다 작음', '앞선 일에 막힘', '기운이 없음', '기타']);
  await reasons.getByRole('button', { name: '생각보다 큼' }).click();
  await reasons.getByRole('button', { name: '방해받음' }).click();
  await reasons.getByRole('button', { name: '기타' }).click();
  await reasons.getByRole('button', { name: '기타' }).click();
  await expect(reasons.getByRole('button', { pressed: true })).toHaveText(['방해받음', '생각보다 큼']);
  await page.getByRole('group', { name: '결과' }).getByRole('button', { name: '일부만 함' }).click();
  await expect(page.getByRole('heading', { name: '회고를 남겼습니다' })).toBeFocused();
  await expect(page.locator('.focus-result')).toHaveText('예상 1시간 30분 · 이 할 일에 집중한 시간 모두 40분');
  await expect(page.getByRole('group', { name: '결과' })).toHaveCount(0);

  const sessionId = (await plannerFocusState(page)).sessions[0].id;
  expect(await calls(page, 'planner_pause_session')).toEqual([{ id: sessionId, expectedVersion: 1 }]);
  expect(await calls(page, 'planner_resume_session')).toEqual([{ id: sessionId, expectedVersion: 2 }]);
  expect(await calls(page, 'planner_complete_session')).toEqual([{ id: sessionId, expectedVersion: 3 }]);
  expect(await calls(page, 'planner_review_session')).toEqual([{ id: sessionId, review: { outcome: 'partial', reason_chips: ['interrupted', 'task_larger'] }, expectedVersion: 4 }]);
  const { sessions: [session], reviews } = await plannerFocusState(page);
  expect([session.state, session.focused_sec, session.paused_sec, session.ended_at]).toEqual(['completed', 40 * 60 + 7, 600, at('10:50:07')]);
  expect(reviews).toEqual([{ session_id: sessionId, outcome: 'partial', reason_chips: ['interrupted', 'task_larger'], note: null }]);

  // Back on 오늘 the block is counted as finished and leaves the blocks still to do (DECISIONS D36).
  await page.getByRole('button', { name: '오늘로 돌아가기' }).click();
  await expect(page.getByRole('region', { name: '오늘의 블록', exact: true }).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');
  await expect(row(page, 0xb1)).toHaveCount(0);
  expect(await dialogMessages(page)).toEqual([]);
});

test('a second session is refused while one runs, and a paused one waits for the running one', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await startFocus(page, 0xb1, '자료 조사');

  // From 오늘 again, another block cannot start: the backend's words, and the row keeps the running session.
  await page.getByRole('button', { name: '오늘로 돌아가기' }).click();
  await row(page, 0xb2).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '집중 시작' }).click();
  await expect(page.getByRole('region', { name: '오늘의 블록', exact: true }).getByRole('alert')).toHaveText('이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await expect(page.getByRole('button', { name: '집중 중 · 자료 조사', exact: true })).toBeVisible();
  expect((await plannerFocusState(page)).sessions).toHaveLength(1);

  // The row opens the running session; paused, it no longer blocks another start.
  await page.getByRole('button', { name: '집중 중 · 자료 조사', exact: true }).click();
  await expect(card(page).getByRole('heading', { level: 2 })).toHaveText('자료 조사');
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('button', { name: '일시정지 · 자료 조사', exact: true })).toBeVisible();

  // Meanwhile a session starts elsewhere: resuming this one is refused, and the row follows the running one.
  await elsewhere(page, 'planner_start_session', { session: { task_id: draft.id } });
  await page.getByRole('button', { name: '다시 시작', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.');
  await expect(card(page).locator('.focus-state')).toHaveText('일시정지');
  await expect(page.getByRole('button', { name: '집중 중 · 초안 쓰기', exact: true })).toBeVisible();

  // Once it is done, the row goes back to the paused session.
  await page.getByRole('button', { name: '집중 중 · 초안 쓰기', exact: true }).click();
  await expect(card(page).getByRole('heading', { level: 2 })).toHaveText('초안 쓰기');
  await expect(card(page).locator('.focus-facts').first()).toHaveText('오전 10:00에 시작');
  await page.getByRole('button', { name: '끝내기', exact: true }).click();
  await expect(page.getByRole('heading', { name: '이번 집중은 어땠나요?' })).toBeFocused();
  await expect(page.getByRole('button', { name: '일시정지 · 자료 조사', exact: true })).toBeVisible();
});

test('a session left running by an earlier run says so and is ended or kept', async ({ page }) => {
  // Started at 08:00, last counted at 08:20 (20 minutes of focus); Rhythm was off since and did not pause it.
  const left = plannerSession({
    id: id(0xf0), task_id: research.id, block_id: id(0xb1), started_at: at('08:00:00'), focused_sec: 1200,
    version: 1, created_at: at('08:00:00'), updated_at: at('08:00:00'),
  });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup({ sessions: [left] }));
  await page.goto('/');

  const sidebarRow = page.getByRole('button', { name: '확인 필요 · 자료 조사', exact: true });
  await expect(sidebarRow).toBeVisible();
  await expect(focusRow(page).locator('.count')).toHaveText('2:00:00');
  await sidebarRow.click();
  const banner = page.getByRole('group', { name: '지난번 집중이 멈추지 않은 채 남아 있습니다' });
  await expect(banner).toContainText('마지막 기록(오전 8:20) 뒤로 꺼져 있던 시간도 집중한 시간에 들어갔습니다.');
  await expect(card(page).locator('.focus-state')).toHaveText('확인 필요');
  await expect(timer(page)).toHaveText('2:00:00');
  await expect(page.getByRole('button', { name: '일시정지', exact: true })).toHaveCount(0);

  // 이어 가기 keeps it running as it is.
  await banner.getByRole('button', { name: '이어 가기' }).click();
  await expect(banner).toHaveCount(0);
  await expect(page.getByRole('button', { name: '일시정지', exact: true })).toBeFocused();
  await expect(page.getByRole('button', { name: '집중 중 · 자료 조사', exact: true })).toBeVisible();
  expect(await calls(page, 'planner_pause_session')).toEqual([]);

  // A start in this run is never taken for one left running; after a relaunch it is again, in the 24-hour clock too.
  await page.reload();
  await openSettings(page, '일반');
  await page.getByRole('group', { name: '시간 표시' }).getByRole('button', { name: '24시간' }).click();
  await page.getByRole('button', { name: '확인 필요 · 자료 조사', exact: true }).click();
  await expect(banner).toContainText('마지막 기록(08:20)');
  await expect(card(page).locator('.focus-facts')).toHaveText('08:00에 시작 · 블록 10:00–11:30 (1시간 30분)');
  await banner.getByRole('button', { name: '끝내기', exact: true }).click();
  await expect(page.getByRole('heading', { name: '이번 집중은 어땠나요?' })).toBeFocused();
  await expect(focusRow(page)).toHaveCount(0);
  const { sessions: [session] } = await plannerFocusState(page);
  expect([session.state, session.focused_sec]).toEqual(['completed', 7200]);
});

test('another device\'s running session is shown as it runs there, never as one this app left running', async ({ page }) => {
  // Started on the phone at 08:00 and still running there (DECISIONS D65); device sync brought it here.
  const phone = plannerSession({
    id: id(0xf0), task_id: research.id, started_at: at('08:00:00'), focused_sec: 1200, client_id: '0193a5f0-0000-7000-8000-0000000000ff', this_device: false,
    version: 1, created_at: at('08:00:00'), updated_at: at('08:00:00'),
  });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup({ sessions: [phone] }));
  await page.goto('/');

  const sidebarRow = page.getByRole('button', { name: '집중 중 · 다른 기기 · 자료 조사', exact: true });
  await expect(sidebarRow).toBeVisible();
  await expect(page.getByRole('button', { name: /^확인 필요/ })).toHaveCount(0);
  await sidebarRow.click();
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await expect(page.locator('#focus-elsewhere')).toHaveText('다른 기기에서 시작한 집중입니다. 여기서 일시정지하거나 끝내면 기기 동기화로 그 기기에도 전해집니다.');
  await expect(page.getByRole('group', { name: '지난번 집중이 멈추지 않은 채 남아 있습니다' })).toHaveCount(0);
  await expect(timer(page)).toHaveText('2:00:00');

  // It can be paused from here like this device's own.
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('button', { name: '일시정지 · 다른 기기 · 자료 조사', exact: true })).toBeVisible();
  expect(await calls(page, 'planner_pause_session')).toEqual([{ id: id(0xf0), expectedVersion: 1 }]);
});

test('a session paused when Rhythm quit comes back paused, and the row leaves with the planner', async ({ page }) => {
  const paused = plannerSession({
    id: id(0xf0), task_id: draft.id, state: 'paused', started_at: at('09:00:00', '2026-11-23'), focused_sec: 1500, paused_sec: 0,
    version: 2, created_at: at('09:00:00', '2026-11-23'), updated_at: at('09:25:00', '2026-11-23'),
  });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup({ sessions: [paused] }));
  await page.goto('/');

  await expect(focusRow(page).locator('.count')).toHaveText('25:00');
  await page.getByRole('button', { name: '일시정지 · 초안 쓰기', exact: true }).click();
  await expect(page.getByRole('group', { name: '지난번 집중이 멈추지 않은 채 남아 있습니다' })).toHaveCount(0);
  await expect(card(page).locator('.focus-facts').first()).toHaveText('11월 23일 (월) 오전 9:00에 시작');
  await expect(timer(page)).toHaveText('25:00');
  await page.getByRole('button', { name: '다시 시작', exact: true }).click();
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await expect(page.getByRole('button', { name: '집중 중 · 초안 쓰기', exact: true })).toBeVisible();

  // Turning 계획 off hides the row; the session stays.
  await openSettings(page, '확장 기능');
  await page.getByRole('switch', { name: '계획 사용 설정', exact: true }).click();
  await expect(focusRow(page)).toHaveCount(0);
  expect((await plannerFocusState(page)).sessions[0].state).toBe('active');
});

test('without the planner there is no focus row and the active session is never read', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: false } });
  await mockPlanner(page, setup({ sessions: [plannerSession({ task_id: research.id })] }));
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '앞으로 7일', exact: true })).toBeVisible();
  await expect(focusRow(page)).toHaveCount(0);
  expect(await calls(page, 'planner_active_session')).toEqual([]);
});

test('a session changed elsewhere is read again, and a refused review keeps the chips', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await startFocus(page, 0xb1, '자료 조사');

  // A pause against an old version: the session is read again and the page says so.
  await failPlannerNext(page, 'planner_pause_session', { code: 'version_conflict', message: '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.', issues: [] });
  const reads = (await calls(page, 'planner_active_session')).length;
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('그사이 다른 곳에서 집중이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect.poll(async () => (await calls(page, 'planner_active_session')).length).toBeGreaterThan(reads);
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(card(page).locator('.focus-state')).toHaveText('일시정지');

  // A refused review says why and keeps what was picked; the next tap goes through.
  await page.getByRole('button', { name: '끝내기', exact: true }).click();
  await failPlannerNext(page, 'planner_review_session', { code: 'internal_error', message: '계획 데이터를 저장하지 못했습니다.', issues: [] });
  const reasons = page.getByRole('group', { name: '영향을 준 것 (선택)' });
  await reasons.getByRole('button', { name: '기운이 없음' }).click();
  await page.getByRole('group', { name: '결과' }).getByRole('button', { name: '막힘' }).click();
  await expect(page.getByRole('alert')).toHaveText('계획 데이터를 저장하지 못했습니다.');
  await expect(reasons.getByRole('button', { pressed: true })).toHaveText(['기운이 없음']);
  await page.getByRole('group', { name: '결과' }).getByRole('button', { name: '막힘' }).click();
  await expect(page.getByRole('heading', { name: '회고를 남겼습니다' })).toBeFocused();
  // No focus counted: the sample cannot teach the estimates.
  await expect(page.locator('.focus-result')).toHaveText('예상 1시간 30분 · 이 할 일에 집중한 시간 모두 0분');
  await expect(page.getByRole('region', { name: '회고를 남겼습니다' }).locator('.muted')).toHaveText('예상 시간이 없거나 집중한 시간이 0분이라 예상 시간을 고치는 데 쓰지 않습니다.');
  expect((await plannerFocusState(page)).reviews.map((review) => [review.outcome, review.reason_chips])).toEqual([['blocked', ['low_energy']]]);
});

test('a session ended elsewhere leaves the page empty with the reason', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await startFocus(page, 0xb1, '자료 조사');
  const [session] = (await plannerFocusState(page)).sessions as PlannerWorkSession[];
  await elsewhere(page, 'planner_complete_session', { id: session.id, expectedVersion: 1 });

  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('heading', { name: '진행 중인 집중이 없습니다' })).toBeVisible();
  await expect(page.getByRole('alert')).toHaveText('그사이 다른 곳에서 집중이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(focusRow(page)).toHaveCount(0);
  await page.getByRole('button', { name: '오늘 열기' }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
});

test('할 일 starts a focus on a task without a block, and says why while another runs', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await navigate(page, '할 일');
  await page.getByRole('button', { name: '초안 쓰기 집중 시작', exact: true }).click();

  // The focus page opens on the task's session; without a block only its start is told.
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  await expect(card(page).getByRole('heading', { level: 2 })).toHaveText('초안 쓰기');
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await expect(card(page).locator('.focus-facts')).toHaveText('오전 10:00에 시작');
  await expect(page.getByRole('button', { name: '집중 중 · 초안 쓰기', exact: true })).toBeVisible();
  expect(await calls(page, 'planner_start_session')).toEqual([{ session: { task_id: draft.id } }]);
  const [session] = (await plannerFocusState(page)).sessions as PlannerWorkSession[];
  expect([session.task_id, session.block_id, session.state]).toEqual([draft.id, null, 'active']);

  // One focus at a time: back on 할 일 another start is refused where it was asked, the focus kept.
  await navigate(page, '할 일');
  const other = page.getByRole('button', { name: '자료 조사 집중 시작', exact: true });
  await other.click();
  await expect(page.getByRole('alert')).toHaveText('이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.');
  await expect(other).toBeFocused();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('할 일');
  expect((await plannerFocusState(page)).sessions).toHaveLength(1);
});

test('the focus page fits a narrow window, and the icon-only row keeps its name', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, setup());
  await page.goto('/');
  await startFocus(page, 0xb1, '자료 조사');
  await expect(timer(page)).toHaveText('0:00');
  await expect(page.getByRole('button', { name: '집중 중 · 자료 조사', exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
  const session = await card(page).boundingBox();
  const main = await page.locator('main').boundingBox();
  expect(session!.x + session!.width).toBeLessThanOrEqual(main!.x + main!.width);
  await page.getByRole('button', { name: '끝내기', exact: true }).click();
  const outcomes = await page.getByRole('group', { name: '결과' }).boundingBox();
  expect(outcomes!.x + outcomes!.width).toBeLessThanOrEqual(main!.x + main!.width);
});
