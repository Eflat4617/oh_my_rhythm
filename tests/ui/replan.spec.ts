import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import {
  changePlannerAvailability, emitReplanAlert, failPlannerNext, mockPlanner, plannerAvailability, plannerBlock, plannerCommitments, plannerGoal, plannerPlanState,
  plannerReplanProposal, plannerReplanState, plannerTask, plannerTerm, replanAlertListening,
} from './planner-fixture';
import { emitDeviceSyncChanged, mockDeviceSync } from './device-sync-fixture';
import type { PlannerBlock, PlannerPlan, PlannerReplanBlock, PlannerReplanProposal } from '../../src/lib/types';

// 다시 맞추기 on 오늘 (TodayReplan.svelte, ReplanDialog.svelte) and its two
// switches. Only the IPC boundary is mocked (planner-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone. Two plans are in force (DECISIONS
// D33): one of the goal 보고서 쓰기, one of the task 발표 자료.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
// Seoul wall time of 2026-11-24 (or another day) as an instant.
const at = (time: string, date = '2026-11-24') => new Date(`${date}T${time}:00+09:00`).toISOString();
const TOMORROW = '2026-11-25';

const research = plannerTask({ id: id(1), title: '자료 조사', due_at: at('18:00', '2026-11-26') });
const draft = plannerTask({ id: id(2), title: '초안 쓰기', due_at: at('18:00', '2026-11-27') });
const slides = plannerTask({ id: id(3), title: '발표 자료', due_at: at('12:00', '2026-11-28') });
const goal = plannerGoal({ id: id(0xa0), title: '보고서 쓰기', task_ids: [research.id, draft.id] });
const tasks = [research, draft, slides];

const REPORT = id(0xd1);
const TALK = id(0xd5);
const plan = (planId: string, versionId: string, scope: PlannerPlan['scope']): PlannerPlan => ({
  id: planId, scope, status: 'active', current_version_id: versionId, availability_version: 1,
  horizon: { start: at('09:00'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 4,
  created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
});
const plans = [plan(REPORT, id(0xd2), { goal_id: goal.id }), plan(TALK, id(0xd6), { task_ids: [slides.id] })];
const block = (n: number, planId: string, taskId: string, start: string, end: string): PlannerBlock & { plan_id: string } =>
  ({ ...plannerBlock({ id: id(n), plan_version_id: planId === REPORT ? id(0xd2) : id(0xd6), task_id: taskId, start_at: start, end_at: end }), plan_id: planId });
// Today 발표 자료 at 11, 자료 조사 at 14 and 초안 쓰기 at 16; 초안 쓰기 again tomorrow at 9.
const blocks = [
  block(0xb1, TALK, slides.id, at('11:00'), at('12:00')),
  block(0xb2, REPORT, research.id, at('14:00'), at('15:30')),
  block(0xb3, REPORT, draft.id, at('16:00'), at('17:00')),
  block(0xb4, REPORT, draft.id, at('09:00', TOMORROW), at('10:30', TOMORROW)),
];
const titles: Record<string, string> = { [research.id]: research.title, [draft.id]: draft.title, [slides.id]: slides.title };
const replanBlock = (taskId: string, start: string, end: string): PlannerReplanBlock => ({ task_id: taskId, title: titles[taskId], start_at: start, end_at: end });
// The schedule a new appointment at 14:00 asks for: 자료 조사 moves to tomorrow at 11.
const moved = [
  replanBlock(draft.id, at('16:00'), at('17:00')),
  replanBlock(draft.id, at('09:00', TOMORROW), at('10:30', TOMORROW)),
  replanBlock(research.id, at('11:00', TOMORROW), at('12:30', TOMORROW)),
];
// What detection found at 9:30: the appointment overlaps 자료 조사's block.
const detected = (overrides: Partial<PlannerReplanProposal> = {}): PlannerReplanProposal => {
  const base = plannerReplanProposal();
  return plannerReplanProposal({
    id: id(0xc1), plan_id: REPORT, base_plan_version_id: id(0xd2), base_plan_version: 4,
    trigger: { kind: 'commitment_conflict', reason: 'commitment_overlap', detected_at: at('09:30'), affected_task_ids: [research.id] },
    candidate: { ...base.candidate, blocks: moved, metrics: { ...base.candidate.metrics, min_slack_min: 240, changed_blocks: 2 }, changed_blocks: 2, bound: 8, flags: ['scope_extended'] },
    before: {
      captured_at: at('09:30'),
      blocks: blocks.filter((item) => item.plan_id === REPORT).map(({ plan_id: _, ...item }) => ({ ...item, title: titles[item.task_id] })),
      metrics: { total_focus_min: 240, min_slack_min: -30, task_slack: [{ task_id: research.id, title: research.title, due_at: research.due_at!, slack_min: -30 }] },
    },
    created_at: at('09:30'), expires_at: at('09:30', TOMORROW), ...overrides,
  });
};

const pane = (page: Page) => page.getByRole('region', { name: '오늘의 블록', exact: true });
const rows = (page: Page) => pane(page).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
const lines = (page: Page) => pane(page).getByRole('list', { name: '대기 중인 다시 맞추기 제안', exact: true }).getByRole('button');
const dialog = (page: Page, name = '다시 맞추기 제안') => page.getByRole('dialog', { name, exact: true });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

async function seed(page: Page, options: Parameters<typeof mockPlanner>[1] = {}, clockFormat: '12h' | '24h' = '12h') {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat });
  await mockPlanner(page, { tasks, goals: [goal], availability: plannerAvailability(), plans, blocks, ...options });
  await page.goto('/');
}

test('a pending proposal shows above the blocks, names its plan and its approval rewrites the day', async ({ page }) => {
  await seed(page, { replanProposals: [detected()] });

  // One line above the rows: why, and which plan by its goal.
  await expect(lines(page)).toHaveText(['다시 맞추기 제안 · 약속과 겹침 · ‘보고서 쓰기’ 계획']);
  expect(await pane(page).locator('.replan-lines ~ .today-blocks').count()).toBe(1);
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:00 발표 자료', '오후 2:00–3:30 자료 조사', '오후 4:00–5:00 초안 쓰기']);
  expect(await calls(page, 'planner_list_replan_proposals')).toContainEqual({ query: { state: 'pending', limit: 100 } });

  // Before and after, by the day each side falls on; the flag in words.
  await lines(page).first().click();
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘보고서 쓰기’ 계획');
  await expect(open.getByRole('heading', { level: 3 })).toBeFocused();
  await expect(open.locator('.replan-why')).toHaveText('약속과 겹침 새로 생긴 약속이 계획한 블록과 겹칩니다.');
  await expect(open.getByText('11월 25일 (수) 오전 9:30까지 승인할 수 있습니다.', { exact: false })).toBeVisible();
  await expect(open.getByRole('list', { name: '알아 둘 점' })).toHaveText('영향받은 할 일만으로는 맞출 수 없어 다른 할 일의 블록도 옮겼습니다.');
  await expect(open.locator('.replan-summary')).toHaveText('빠지는 블록 1개 · 생기는 블록 1개 · 마감 여유 −30분 → 4시간');
  await expect(open.getByRole('region', { name: '오늘' }).getByRole('listitem')).toHaveText(['빠짐 오후 2:00–3:30 · 1시간 30분 자료 조사']);
  await expect(open.getByRole('region', { name: '내일' }).getByRole('listitem')).toHaveText(['생김 오전 11:00–오후 12:30 · 1시간 30분 자료 조사']);
  await expect(open.getByText('그 밖의 블록 2개는 그대로입니다.')).toBeVisible();

  // Escape leaves it pending and gives focus back to its line.
  await page.keyboard.press('Escape');
  await expect(open).toBeHidden();
  await expect(lines(page).first()).toBeFocused();

  // A schedule rule it would break now: the rules in Korean under the backend's words, and a way to compute it again.
  await failPlannerNext(page, 'planner_approve_replan_proposal', {
    code: 'constraint_violation', message: '이 제안대로 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다시 맞추기를 다시 요청해 주세요.', issues: [],
    violations: [
      { code: 'H6', task_id: null, message_code: 'h6_daily_focus_exceeded', params: { date: TOMORROW, maxDailyFocusMin: 240, totalMin: 270 } },
      // Another plan's block over an appointment: its task is named from the open tasks.
      { code: 'H1', task_id: slides.id, message_code: 'h1_commitment_overlap', params: { taskId: slides.id, startAt: at('11:00'), endAt: at('12:00') } },
    ],
  });
  await lines(page).first().click();
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open.getByRole('alert')).toHaveText('이 제안대로 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다시 맞추기를 다시 요청해 주세요.');
  const unmet = open.getByRole('list', { name: '맞지 않는 조건' }).getByRole('listitem');
  await expect(unmet).toHaveCount(2);
  await expect(unmet.nth(1)).toHaveText('“발표 자료” 할 일의 블록(11월 24일 (화) 오전 11:00–오후 12:00)이 약속과 겹칩니다.');
  await expect(open.getByRole('button', { name: '지금 상태로 다시 계산' })).toBeVisible();

  // Approving writes the plan's next version: the day loses 자료 조사, the line goes and the pane says so.
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open).toBeHidden();
  await expect(pane(page).getByRole('status')).toHaveText('‘보고서 쓰기’ 계획을 다시 맞췄습니다.');
  await expect(pane(page).getByRole('heading', { name: '오늘의 블록' })).toBeFocused();
  await expect(rows(page).locator('.event-title')).toHaveText(['오전 11:00–오후 12:00 발표 자료', '오후 4:00–5:00 초안 쓰기']);
  await expect(lines(page)).toHaveCount(0);
  expect(await calls(page, 'planner_approve_replan_proposal')).toEqual([{ id: id(0xc1), availabilityVersion: 1 }, { id: id(0xc1), availabilityVersion: 1 }]);
  const { plans: after, blocks: written } = await plannerPlanState(page);
  expect(after.find((item) => item.id === REPORT)?.version).toBe(5);
  expect(after.find((item) => item.id === TALK)?.version).toBe(4);
  expect(written.filter((item) => item.plan_id === REPORT && item.status === 'planned').map((item) => [item.task_id, item.start_at]))
    .toEqual(moved.map((item) => [item.task_id, item.start_at]));
  expect((await plannerReplanState(page)).proposals.map((item) => item.state)).toEqual(['approved']);
});

test('다시 맞추기 요청 asks which plan, a rejection holds it back and the day\'s cap says when to ask again', async ({ page }) => {
  await seed(page);
  await expect(rows(page)).toHaveCount(3);
  await expect(lines(page)).toHaveCount(0);

  // Two plans in force: the request names one, by its goal or its task.
  await pane(page).getByRole('button', { name: '다시 맞추기 요청' }).click();
  const asking = dialog(page, '다시 맞추기 요청');
  const choices = asking.getByRole('group', { name: '다시 맞출 계획' }).getByRole('radio');
  await expect(choices).toHaveCount(2);
  await expect(asking.getByRole('radio', { name: '‘보고서 쓰기’ 계획' })).toBeChecked();
  await expect(asking.getByRole('radio', { name: '‘보고서 쓰기’ 계획' })).toBeFocused();
  await asking.getByRole('radio', { name: '‘발표 자료’ 계획' }).check();
  await asking.getByRole('button', { name: '제안 만들기' }).click();

  // Nothing would change: the proposal says so, and a line now waits on the pane.
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘발표 자료’ 계획');
  await expect(open.getByRole('heading', { level: 3 })).toBeFocused();
  await expect(open.locator('.replan-why')).toHaveText('직접 요청 다시 맞추기를 직접 요청했습니다.');
  await expect(open.getByText('바뀌는 블록이 없습니다. 지금 일정 그대로입니다.')).toBeVisible();
  await expect(open.getByText('그 밖의 블록 1개는 그대로입니다.')).toBeVisible();
  expect(await calls(page, 'planner_request_replan_proposal')).toEqual([{ request: { plan_id: TALK } }]);

  // A rejection says what it holds back until when, and keeps the person's reason to itself.
  await open.getByRole('button', { name: '거절', exact: true }).click();
  await expect(open.getByRole('heading', { name: '이 제안을 거절할까요?' })).toBeFocused();
  await expect(open.getByText('거절하면 11월 25일 (수) 오전 10:00까지 이 계획의 다시 맞추기를 직접 요청할 수 없습니다.')).toBeVisible();
  await open.getByLabel('거절 이유 (선택)').focus();
  await page.keyboard.insertText('오늘은 이대로 할게요');
  await open.getByRole('button', { name: '거절하기' }).click();
  await expect(open).toBeHidden();
  await expect(pane(page).getByRole('status')).toHaveText('제안을 거절했습니다. 지금 일정은 그대로입니다.');
  await expect(lines(page)).toHaveCount(0);
  const [made] = (await plannerReplanState(page)).proposals;
  expect(await calls(page, 'planner_reject_replan_proposal')).toEqual([{ id: made.id, expectedVersion: 1, reason: '오늘은 이대로 할게요' }]);
  const held = await plannerReplanState(page);
  expect(held.holds).toEqual([{ plan_id: TALK, reason: 'user_request', until: '2026-11-25T01:00:00.000Z' }]);
  expect(held.rejectReasons[made.id]).toBe('오늘은 이대로 할게요');
  await expect(page.getByText('오늘은 이대로 할게요')).toHaveCount(0);

  // Asking again for that plan is held back: the backend's words and the next allowed time.
  await pane(page).getByRole('button', { name: '다시 맞추기 요청' }).click();
  await asking.getByRole('radio', { name: '‘발표 자료’ 계획' }).check();
  await asking.getByRole('button', { name: '제안 만들기' }).click();
  await expect(asking.getByRole('alert')).toHaveText(
    '이 계획에서 같은 이유의 제안을 거절한 지 하루가 지나지 않았습니다. 나중에 다시 요청해 주세요. 11월 25일 (수) 오전 10:00부터 다시 요청할 수 있습니다.');

  // The other plan can be asked for; a third proposal the same day is past the day's cap of two.
  await asking.getByRole('radio', { name: '‘보고서 쓰기’ 계획' }).check();
  await asking.getByRole('button', { name: '제안 만들기' }).click();
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘보고서 쓰기’ 계획');
  await open.getByRole('button', { name: '닫기' }).click();
  await expect(lines(page)).toHaveText(['다시 맞추기 제안 · 직접 요청 · ‘보고서 쓰기’ 계획']);
  await pane(page).getByRole('button', { name: '다시 맞추기 요청' }).click();
  await asking.getByRole('button', { name: '제안 만들기' }).click();
  await expect(asking.getByRole('alert')).toHaveText(
    '오늘은 다시 맞추기 제안을 더 받을 수 없습니다. 내일 다시 요청해 주세요. 11월 25일 (수) 오전 12:00부터 다시 요청할 수 있습니다.');
  expect((await calls(page, 'planner_request_replan_proposal')).length).toBe(4);
});

test('an expired proposal and changed hours (412) offer a proposal from the day as it is', async ({ page }) => {
  // Detected yesterday at 11: it may be approved until 11 today.
  await seed(page, {
    replanProposals: [detected({ created_at: at('11:00', '2026-11-23'), expires_at: at('11:00'), trigger: { kind: 'commitment_conflict', reason: 'commitment_overlap', detected_at: at('11:00', '2026-11-23'), affected_task_ids: [research.id] } })],
    replanCandidates: { [REPORT]: moved },
  });
  await lines(page).first().click();
  const open = dialog(page);
  await expect(open.getByText('11월 24일 (화) 오전 11:00까지 승인할 수 있습니다.', { exact: false })).toBeVisible();

  // Past its day the approval is refused, the proposal is read again as expired and only a new one can follow.
  await page.clock.setFixedTime(new Date('2026-11-24T11:05:00+09:00'));
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open.getByRole('alert')).toHaveText('만든 지 하루가 지난 제안입니다. 다시 맞추기를 다시 요청해 주세요.');
  await expect(open.locator('.replan-state')).toHaveText('기한이 지났거나 그사이 계획이 바뀌어 더는 승인할 수 없는 제안입니다.');
  await expect(open.getByRole('button', { name: '승인', exact: true })).toHaveCount(0);
  await expect(open.getByRole('button', { name: '거절', exact: true })).toHaveCount(0);
  await open.getByRole('button', { name: '지금 상태로 다시 계산' }).click();
  await expect(open.locator('.replan-why')).toHaveText('직접 요청 다시 맞추기를 직접 요청했습니다.');
  await expect(open.locator('.replan-summary')).toContainText('빠지는 블록 1개 · 생기는 블록 1개');
  await expect(open.getByRole('heading', { level: 3 })).toBeFocused();
  expect(await calls(page, 'planner_request_replan_proposal')).toEqual([{ request: { plan_id: REPORT, reason: 'commitment_overlap' } }]);

  // The hours changed since: 412, said in words, and computed again from the hours as they are.
  await changePlannerAvailability(page, {});
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open.getByRole('alert')).toHaveText('그사이 가용 시간이나 약속이 바뀌어 이 제안은 승인할 수 없습니다. 지금 상태로 다시 계산해 주세요.');
  await open.getByRole('button', { name: '지금 상태로 다시 계산' }).click();
  await expect(open.getByRole('alert')).toHaveCount(0);
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open).toBeHidden();
  await expect(pane(page).getByRole('status')).toHaveText('‘보고서 쓰기’ 계획을 다시 맞췄습니다.');
  const approvals = await calls(page, 'planner_approve_replan_proposal');
  const { proposals } = await plannerReplanState(page);
  expect(proposals.map((item) => item.state)).toEqual(['expired', 'superseded', 'approved']);
  expect(approvals).toEqual([
    { id: id(0xc1), availabilityVersion: 1 }, { id: proposals[1].id, availabilityVersion: 1 }, { id: proposals[2].id, availabilityVersion: 2 },
  ]);
});

test('a clicked alert opens its proposal on 오늘, in the clock format, whatever state it is in', async ({ page }) => {
  const expired = detected({ id: id(0xc2), state: 'expired', version: 2, created_at: at('09:00', '2026-11-22'), expires_at: at('09:00', '2026-11-23') });
  await seed(page, { replanProposals: [detected(), expired], pendingReplanAlert: id(0xc1) }, '24h');

  // A click before the window listened: the activation command hands it over and 오늘 opens it.
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘보고서 쓰기’ 계획');
  await expect(open.getByText('11월 25일 (수) 09:30까지 승인할 수 있습니다.', { exact: false })).toBeVisible();
  await expect(open.getByRole('region', { name: '내일' }).getByRole('listitem')).toHaveText(['생김 11:00–12:30 · 1시간 30분 자료 조사']);
  expect(await calls(page, 'planner_replan_alert_activation')).toHaveLength(1);
  expect(await replanAlertListening(page)).toBe(true);
  await page.keyboard.press('Escape');
  await expect(open).toBeHidden();
  await expect(pane(page).getByRole('heading', { name: '오늘의 블록' })).toBeFocused();

  // From another page a click opens 오늘 on its proposal: one that expired says so and offers a new one only.
  await navigate(page, '설정');
  await emitReplanAlert(page, id(0xc2));
  await expect(open.locator('.replan-state')).toHaveText('기한이 지났거나 그사이 계획이 바뀌어 더는 승인할 수 없는 제안입니다.');
  await expect(open.getByRole('button', { name: '승인', exact: true })).toHaveCount(0);
  await expect(open.getByRole('button', { name: '지금 상태로 다시 계산' })).toBeVisible();
  await open.getByRole('button', { name: '닫기' }).click();
  await expect(open).toBeHidden();

  // A proposal that is no longer there.
  await emitReplanAlert(page, id(0xcf));
  await expect(pane(page).getByRole('status')).toHaveText('알림을 보낸 다시 맞추기 제안을 찾을 수 없습니다. 이미 지워졌을 수 있습니다.');
  await expect(open).toBeHidden();
});

test('device sync\'s 다시 맞추기 필요 offers that plan\'s 다시 맞추기 on 오늘, and overlapping terms point to 설정 › 학기', async ({ page }) => {
  // Another device's merged terms overlap this device's (the merge leaves both, PHASE5-PLAN §2.5).
  const fall = plannerTerm({ id: id(0xe1), title: '2026년 2학기', start_date: '2026-09-01', end_date: '2026-12-21' });
  const autumn = plannerTerm({ id: id(0xe2), title: '가을 학기', start_date: '2026-09-02', end_date: '2026-12-19' });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks, goals: [goal], availability: plannerAvailability(), plans, blocks, semester: true, terms: [fall, autumn] });
  await mockDeviceSync(page, { state: 'on' });
  await page.goto('/');
  await expect(rows(page)).toHaveCount(3);
  const needed = pane(page).getByRole('group', { name: '기기 동기화로 뺀 블록', exact: true });
  await expect(needed).toHaveCount(0);

  // A round's merge took blocks ahead from 보고서 쓰기's plan (and from a plan no longer in force).
  await emitDeviceSyncChanged(page, { replan: [REPORT, id(0xdead)], overlapping_terms: [[fall.id, autumn.id]] });
  await expect(needed.getByRole('listitem')).toHaveText(['다른 기기의 블록과 시간이 겹쳐 ‘보고서 쓰기’ 계획의 앞으로의 블록 일부를 뺐습니다. 다시 맞추기']);
  const terms = pane(page).locator('#today-sync-terms');
  await expect(terms).toContainText('기기 동기화로 다른 기기의 학기를 받아, 기간이 겹치는 학기가 있습니다.');

  // 다시 맞추기 asks for that plan; a rejection settles the line.
  await needed.getByRole('button', { name: '다시 맞추기', exact: true }).click();
  const asking = dialog(page, '다시 맞추기 요청');
  await expect(asking.getByRole('radio', { name: '‘보고서 쓰기’ 계획' })).toBeChecked();
  await asking.getByRole('button', { name: '제안 만들기' }).click();
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘보고서 쓰기’ 계획');
  await open.getByRole('button', { name: '거절', exact: true }).click();
  await open.getByRole('button', { name: '거절하기' }).click();
  await expect(open).toBeHidden();
  await expect(needed).toHaveCount(0);
  expect(await calls(page, 'planner_request_replan_proposal')).toEqual([{ request: { plan_id: REPORT } }]);

  // Another round asks again for both plans; 닫기 lets them be.
  await emitDeviceSyncChanged(page, { replan: [REPORT, TALK] });
  await expect(needed.getByRole('listitem')).toHaveCount(2);
  await needed.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(needed).toHaveCount(0);

  // The term line opens 설정 › 학기, which names the overlapping terms; 오늘 no longer repeats it.
  await terms.getByRole('button', { name: '설정 › 학기 열기' }).click();
  await expect(page.locator('#semester-overlap')).toHaveText(
    '기간이 겹치는 학기가 있습니다: ‘2026년 2학기’(2026-09-01 – 2026-12-21), ‘가을 학기’(2026-09-02 – 2026-12-19). 이 기기에서는 겹치게 만들 수 없지만, 기기 동기화로 다른 기기에서 만든 학기를 받으면 생길 수 있습니다. 한 학기의 날짜를 고치거나 학기를 지워 주세요.');
  await navigate(page, '오늘');
  await expect(rows(page)).toHaveCount(3);
  await expect(terms).toHaveCount(0);
});

test('자동으로 찾기 sits in 설정 › 계획 and 제안 알림 in 알림, both off until turned on', async ({ page }) => {
  await seed(page);
  await page.evaluate(() => (window as any).__fixture.setNotificationSettings({ block_reminders: true }));
  const saved = async () => (await calls(page, 'proactive_save')).at(-1)?.settings;

  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true }).click();
  const detection = page.getByRole('switch', { name: '다시 맞추기 제안 자동으로 찾기' });
  await expect(detection).toHaveAttribute('aria-checked', 'false');
  await detection.click();
  await expect(detection).toHaveAttribute('aria-checked', 'true');
  // Saved over the settings as they are: the block reminders stay on.
  expect(await saved()).toMatchObject({ replan_detection: true, block_reminders: true });

  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '알림·백그라운드', exact: true }).click();
  const alerts = page.getByRole('switch', { name: '다시 맞추기 제안 알림' });
  await expect(alerts).toHaveAttribute('aria-checked', 'false');
  await expect(alerts).toBeDisabled();
  await page.getByRole('switch', { name: '알림 활성화' }).click();
  await expect(alerts).toBeEnabled();
  await alerts.click();
  await expect(alerts).toHaveAttribute('aria-checked', 'true');
  expect(await saved()).toMatchObject({ replan_alerts: true, replan_detection: true, block_reminders: true, notifications_enabled: true });

  // Without the planner neither switch is there.
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '확장 기능', exact: true }).click();
  await page.getByRole('switch', { name: '계획 사용 설정' }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '알림·백그라운드', exact: true }).click();
  await expect(page.getByRole('switch', { name: '블록 시작 전 알림' })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: '다시 맞추기 제안 알림' })).toHaveCount(0);
});

test('the proposal dialog fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 420, height: 760 });
  await seed(page, { replanProposals: [detected()] });
  await lines(page).first().click();
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toBeFocused();
  const box = await open.boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(420);
  expect(await open.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  await expect(open.getByRole('button', { name: '승인', exact: true })).toBeInViewport();
  await expect(open.getByRole('button', { name: '거절', exact: true })).toBeInViewport();
});

// ---- 겹친 블록 (DECISIONS D47): a saved appointment or timetable over blocks ----

async function openPlannerSettings(page: Page, pane = '계획', heading = '약속') {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: pane, exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: heading, exact: true })).toBeVisible();
}

// Adds an appointment today from `hour`:00 for an hour in the 약속 dialog of 설정 › 계획 (24-hour clock).
async function addAppointment(page: Page, title: string, hour: string) {
  await page.getByRole('button', { name: '약속 추가', exact: true }).click();
  const adding = page.getByRole('dialog', { name: '약속 추가' });
  await adding.getByRole('textbox', { name: '제목' }).fill(title);
  const start = adding.getByRole('group', { name: '시작 시각', exact: true });
  await start.getByRole('combobox', { name: '시' }).selectOption(hour);
  await start.getByRole('combobox', { name: '분' }).selectOption('00');
  await adding.getByRole('button', { name: '추가', exact: true }).click();
  return adding;
}

test('an appointment saved over a plan\'s blocks names the plan, and its 다시 맞추기 asks for that plan at once', async ({ page }) => {
  await seed(page, { replanCandidates: { [REPORT]: moved } }, '24h');
  await openPlannerSettings(page);
  // Over 자료 조사's block (14:00–15:30) of the goal's plan.
  const adding = await addAppointment(page, '교수님 면담', '14');

  // The appointment is saved; the dialog stays to say which plan's blocks it lies over.
  await expect(adding.locator('.commitment-saved')).toHaveText('약속을 추가했습니다.');
  const [made] = (await plannerCommitments(page)).filter((item) => item.title === '교수님 면담');
  expect(made).toMatchObject({ start_at: at('14:00'), end_at: at('15:00') });
  expect(await calls(page, 'planner_list_block_conflicts')).toEqual([{ commitmentIds: [made.id] }]);
  const notice = adding.getByRole('group', { name: '겹친 블록' });
  await expect(notice.locator('.block-conflict-text')).toHaveText(['‘보고서 쓰기’의 블록 1개가 이 약속과 겹칩니다.']);
  await expect(notice).toContainText('다른 계획은 이 블록 때문에 막히지 않습니다.');
  await expect(adding.getByRole('heading', { level: 2, name: '약속 추가' })).toBeFocused();

  // 다시 맞추기 asks at once for that plan's tasks over the appointment, and shows the proposal.
  await notice.getByRole('button', { name: '‘보고서 쓰기’ 계획 다시 맞추기' }).click();
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘보고서 쓰기’ 계획');
  expect(await calls(page, 'planner_request_replan_proposal')).toEqual([{ request: { plan_id: REPORT, affected_task_ids: [research.id] } }]);
  await expect(open.getByRole('region', { name: '오늘' }).getByRole('listitem')).toHaveText(['빠짐 14:00–15:30 · 1시간 30분 자료 조사']);

  // Approved: the plan's blocks leave the appointment, and its line goes.
  await open.getByRole('button', { name: '승인', exact: true }).click();
  await expect(open).toBeHidden();
  await expect(adding.getByText('‘보고서 쓰기’ 계획을 다시 맞췄습니다.')).toBeVisible();
  await expect(notice).toHaveCount(0);
  expect((await plannerReplanState(page)).proposals.map((proposal: PlannerReplanProposal) => proposal.state)).toEqual(['approved']);

  // Closing hands on the save, as a dialog without a conflict does at once.
  await adding.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(adding).toBeHidden();
  await expect(page.locator('#planner-commitments').getByRole('status').first()).toHaveText('약속을 추가했습니다.');

  // An appointment over no block closes the dialog as before.
  const clear = await addAppointment(page, '저녁 약속', '19');
  await expect(clear).toBeHidden();
  await expect(page.locator('#planner-commitments').getByRole('status').first()).toHaveText('약속을 추가했습니다.');
});

test('a conflict\'s 다시 맞추기 is not held back by the day\'s cap, and a held-back one says when to ask again', async ({ page }) => {
  // Two proposals were made today: the day's cap is reached.
  await seed(page, { replanProposals: [detected(), detected({ id: id(0xc2), state: 'rejected', version: 2 })] }, '24h');
  await openPlannerSettings(page);
  // Over 발표 자료's block (11:00–12:00) of the task's plan.
  const adding = await addAppointment(page, '전화 상담', '11');
  const notice = adding.getByRole('group', { name: '겹친 블록' });
  await expect(notice.locator('.block-conflict-text')).toHaveText(['‘발표 자료’의 블록 1개가 이 약속과 겹칩니다.']);
  await notice.getByRole('button', { name: '‘발표 자료’ 계획 다시 맞추기' }).click();
  const open = dialog(page);
  await expect(open.getByRole('heading', { level: 3 })).toHaveText('‘발표 자료’ 계획');
  expect(await calls(page, 'planner_request_replan_proposal')).toEqual([{ request: { plan_id: TALK, affected_task_ids: [slides.id] } }]);
  await open.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(open).toBeHidden();

  // A request held back (here by the backend's hold) says when it may be made again.
  await failPlannerNext(page, 'planner_request_replan_proposal', {
    code: 'replan_suppressed', message: '이 계획에서 같은 이유의 제안을 거절한 지 하루가 지나지 않았습니다. 나중에 다시 요청해 주세요.', issues: [], retry_after_sec: 1800,
  });
  await notice.getByRole('button', { name: '‘발표 자료’ 계획 다시 맞추기' }).click();
  const asking = dialog(page, '다시 맞추기 요청');
  await expect(asking.getByRole('alert')).toContainText('나중에 다시 요청해 주세요.');
  await expect(asking.getByRole('alert')).toContainText('10:30부터 다시 요청할 수 있습니다.');
});

test('a saved timetable over planned blocks names each plan and offers its 다시 맞추기', async ({ page }) => {
  await seed(page, { semester: true, terms: [plannerTerm()] }, '24h');
  await openPlannerSettings(page, '학기', '학기');
  await page.getByRole('button', { name: '+ 수업 추가', exact: true }).click();
  const row = page.locator('#semester-timetable .timetable-row').first();
  await row.getByLabel('과목', { exact: true }).fill('자료구조');
  await row.getByRole('group', { name: '자료구조 요일', exact: true }).getByRole('button', { name: '화요일' }).click();
  const start = row.getByRole('group', { name: '자료구조 시작 시각', exact: true });
  await start.getByRole('combobox', { name: '시', exact: true }).selectOption('14');
  await start.getByRole('combobox', { name: '분', exact: true }).selectOption('00');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(page.locator('#semester-timetable > .archive-feedback').first()).toHaveText('시간표를 저장했습니다. 수업 1개가 학기 동안 매주 시간을 비워 둡니다.');
  const [made] = (await plannerCommitments(page)).filter((item) => item.kind === 'class');
  expect(await calls(page, 'planner_list_block_conflicts')).toEqual([{ commitmentIds: [made.id] }]);
  // Tuesdays 14:00–15:15 lie over 자료 조사's block today; 발표 자료 at 11 is clear.
  const notice = page.locator('#semester-timetable').getByRole('group', { name: '겹친 블록' });
  await expect(notice.locator('.block-conflict-text')).toHaveText(['‘보고서 쓰기’의 블록 1개가 시간표의 수업과 겹칩니다.']);
  await expect(notice.getByRole('button', { name: '‘보고서 쓰기’ 계획 다시 맞추기' })).toBeVisible();
});
