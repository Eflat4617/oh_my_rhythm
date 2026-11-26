import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerEstimation, failPlannerNext, mockPlanner, plannerAvailability, plannerBlock, plannerEstimate, plannerEstimationSample, plannerEstimationState, plannerState, plannerTask } from './planner-fixture';
import type { PlannerPlan, PlannerTask } from '../../src/lib/types';

// 내 패턴 and the estimate of one task (EstimationProfile.svelte, the 할 일
// page's 예상 시간 and 계획하기, PlanFlow at 일정안 for one task; DECISIONS
// D28). Only the IPC boundary is mocked (planner-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const mornings = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '12:00', kind: 'work' as const })) });

const row = (page: Page, title: string) => page.locator('.planner-tasks .task').filter({ has: page.locator('.task-title', { hasText: title }) });
const feedback = (page: Page) => page.locator('.planner-tasks .archive-feedback');
const patterns = (page: Page) => page.getByRole('region', { name: '내 패턴', exact: true });
const records = (page: Page) => page.getByRole('list', { name: '회고 기록', exact: true });
const sample = (page: Page, name: string) => page.getByRole('switch', { name: `${name} 기록을 통계에 포함`, exact: true });
const usual = (page: Page) => page.getByRole('spinbutton', { name: '보통 (분)', exact: true });
const roomy = (page: Page) => page.getByRole('spinbutton', { name: '넉넉히 (분, 선택)', exact: true });

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

async function setup(page: Page, options: Parameters<typeof mockPlanner>[1] = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, options);
  await page.goto('/');
  await openTodos(page);
}

async function openPatterns(page: Page) {
  await page.getByRole('button', { name: '내 패턴', exact: true }).click();
  await expect(page.getByRole('heading', { name: '내 패턴', exact: true })).toBeFocused();
}

// Six tasks, one sample each (자료 조사 two), and one of a task deleted since:
// three work steps that count, one far off them, one of each kind left out by
// the user or by a later sample, one review step and one task made on 할 일.
const tasks = [
  task(1, '자료 조사'), task(2, '초안 쓰기'), task(3, '표 만들기'), task(4, '발표 연습'), task(5, '책 반납'),
  task(6, '메일 보내기', { estimate: plannerEstimate({ p50: 60, p90: 130 }, { p50: 75, p90: 160 }) }),
];
const samples = [
  plannerEstimationSample({ feedback_id: id(0xf01), task_id: id(1), task_kind: 'work', estimated_p50: 60, actual_focus_min: 90, created_at: '2026-11-16T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf02), task_id: id(5), estimated_p50: 45, actual_focus_min: 45, excluded: true, version: 2, created_at: '2026-11-17T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf03), task_id: id(0x99), task_kind: 'review', estimated_p50: 30, actual_focus_min: 30, created_at: '2026-11-18T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf04), task_id: id(4), task_kind: 'work', estimated_p50: 30, actual_focus_min: 150, created_at: '2026-11-19T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf05), task_id: id(6), estimated_p50: 40, actual_focus_min: 50, created_at: '2026-11-20T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf06), task_id: id(3), task_kind: 'work', estimated_p50: 30, actual_focus_min: 33, created_at: '2026-11-21T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf07), task_id: id(2), task_kind: 'work', estimated_p50: 60, actual_focus_min: 72, created_at: '2026-11-22T03:00:00.000Z' }),
  plannerEstimationSample({ feedback_id: id(0xf08), task_id: id(1), task_kind: 'work', estimated_p50: 60, actual_focus_min: 66, created_at: '2026-11-23T03:00:00.000Z' }),
];

test('내 패턴 opens from 할 일 and words what the reviews taught', async ({ page }) => {
  await setup(page, { tasks, estimation: samples });
  await openPatterns(page);
  const view = patterns(page);
  await expect(view.locator('.patterns-facts dt')).toHaveText(['반영된 기록', '신뢰도', '실제 ÷ 예상']);
  // Five count: 251 minutes over 220 estimated.
  await expect(view.locator('.patterns-facts dd')).toHaveText(['5개', '보통 · 50%', '1.14배']);
  await expect(view.locator('.patterns-lean')).toHaveText('예상보다 14% 더 걸립니다.');
  await expect(view.getByRole('region', { name: '예상 시간에 쓰는 방법' })).toContainText('기록이 n개면 n ÷ (n + 5)만큼 반영합니다.');
  await expect(view.getByRole('region', { name: '예상 시간에 쓰는 방법' })).toContainText('표준편차의 2.5배 넘게 벗어남');
  // Only the task made on 할 일 counts without a group: it is compared, never corrected.
  await expect(view.getByRole('region', { name: '예상 시간에 쓰는 방법' })).toContainText('예상 시간을 고치지 않습니다. 지금 반영된 기록 가운데 1개가 그렇습니다.');

  // The kinds, the most samples first, each with the correction it applies.
  await expect(view.locator('.patterns-group-title')).toHaveText(['작업 단계', '검토 단계']);
  await expect(view.locator('.patterns-group .notice-meta')).toHaveText(['기록 3개신뢰도 낮음 · 38%', '기록 1개신뢰도 낮음 · 17%']);
  await expect(view.locator('.patterns-figure')).toHaveText(['보통 시간 ×1.05 · 넉넉한 시간 ×1.09', '보통 시간 ×1 · 넉넉한 시간 ×1']);
  await expect(view.locator('.patterns-group .footnote')).toHaveText(['이 종류의 단계는 보통 시간을 5% 늘려 잡습니다.', '이 종류의 단계는 보통 시간을 그대로 둡니다.']);
  await expect(view.getByRole('button', { name: '이 틀의 기록 지우기' })).toHaveCount(0);

  // Every sample, newest first, with how learning treats it now.
  await expect(view.getByRole('heading', { name: '기록 8개' })).toBeVisible();
  await expect(records(page).locator('.patterns-record-title')).toHaveText(['자료 조사', '초안 쓰기', '표 만들기', '메일 보내기', '발표 연습', '삭제한 할 일', '책 반납', '자료 조사']);
  await expect(records(page).locator('.patterns-standing')).toHaveText(['반영 중', '반영 중', '반영 중', '반영 중', '평소와 달라 빠짐', '반영 중', '직접 뺌', '최근 기록만 셈']);
  await expect(records(page).locator('.patterns-record').first().locator('.notice-meta')).toHaveText('11월 23일 (월) 예상 1시간 → 실제 1시간 6분 1.1배 반영 중');
  await expect(sample(page, '책 반납 11월 17일 (화)')).toHaveAttribute('aria-checked', 'false');
  await expect(sample(page, '자료 조사 11월 23일 (월)')).toHaveAttribute('aria-checked', 'true');

  // Back to the list, focus on the button that opened it.
  await view.getByRole('button', { name: '할 일 목록' }).click();
  await expect(patterns(page)).toHaveCount(0);
  await expect(page.getByRole('button', { name: '내 패턴', exact: true })).toBeFocused();
  await expect(row(page, '메일 보내기').locator('.notice-meta')).toContainText('예상 1시간 15분');
});

test('a sample is left out of learning and taken back, and a stale or forgotten one is read again', async ({ page }) => {
  await setup(page, { tasks, estimation: samples });
  await openPatterns(page);
  const view = patterns(page);

  // Leaving out 자료 조사's latest sample lets its earlier one count instead.
  await sample(page, '자료 조사 11월 23일 (월)').click();
  await expect(view.locator('.archive-feedback')).toHaveText('이 기록을 통계에서 뺐습니다.');
  await expect(sample(page, '자료 조사 11월 23일 (월)')).toHaveAttribute('aria-checked', 'false');
  await expect(sample(page, '자료 조사 11월 23일 (월)')).toBeFocused();
  await expect(records(page).locator('.patterns-standing')).toHaveText(['직접 뺌', '반영 중', '반영 중', '반영 중', '평소와 달라 빠짐', '반영 중', '직접 뺌', '반영 중']);
  await expect(view.locator('.patterns-facts dd')).toHaveText(['5개', '보통 · 50%', '1.25배']);
  await expect(view.locator('.patterns-figure').first()).toHaveText('보통 시간 ×1.09 · 넉넉한 시간 ×1.23');
  expect(await calls(page, 'planner_update_estimation_feedback')).toEqual([{ id: id(0xf08), patch: { excluded: true }, expectedVersion: 1 }]);

  await sample(page, '자료 조사 11월 23일 (월)').click();
  await expect(view.locator('.archive-feedback')).toHaveText('이 기록을 다시 통계에 넣었습니다.');
  await expect(sample(page, '자료 조사 11월 23일 (월)')).toHaveAttribute('aria-checked', 'true');
  await expect(view.locator('.patterns-facts dd')).toHaveText(['5개', '보통 · 50%', '1.14배']);
  expect((await calls(page, 'planner_update_estimation_feedback'))[1]).toEqual({ id: id(0xf08), patch: { excluded: false }, expectedVersion: 2 });

  // Changed on another device: read again, then the next try takes the new version.
  await changePlannerEstimation(page, id(0xf07), { excluded: true });
  await sample(page, '초안 쓰기 11월 22일 (일)').click();
  await expect(view.getByRole('alert')).toHaveText('그사이 다른 곳에서 이 기록이 바뀌어 내 패턴을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(sample(page, '초안 쓰기 11월 22일 (일)')).toHaveAttribute('aria-checked', 'false');
  await sample(page, '초안 쓰기 11월 22일 (일)').click();
  await expect(sample(page, '초안 쓰기 11월 22일 (일)')).toHaveAttribute('aria-checked', 'true');
  await expect(view.getByRole('alert')).toHaveCount(0);
  expect((await plannerEstimationState(page)).find((item) => item.feedback_id === id(0xf07))).toMatchObject({ excluded: false, version: 3 });

  // Forgotten on another device: the backend's words, and the sample leaves the list.
  await changePlannerEstimation(page, id(0xf06), { deleted: true });
  await sample(page, '표 만들기 11월 21일 (토)').click();
  await expect(view.getByRole('alert')).toHaveText('학습에 쓴 기록을 찾을 수 없습니다. 내 패턴을 다시 불러와 주세요.');
  await expect(records(page).locator('.patterns-record-title')).toHaveText(['자료 조사', '초안 쓰기', '메일 보내기', '발표 연습', '삭제한 할 일', '책 반납', '자료 조사']);

  // A refusal outside the planner keeps the switch as the backend has it.
  await failPlannerNext(page, 'planner_update_estimation_feedback', { code: 'internal_error', message: '작업을 완료하지 못했습니다. 다시 시도해 주세요.', issues: [] });
  await sample(page, '메일 보내기 11월 20일 (금)').click();
  await expect(view.getByRole('alert')).toHaveText('작업을 완료하지 못했습니다. 다시 시도해 주세요.');
  await expect(sample(page, '메일 보내기 11월 20일 (금)')).toHaveAttribute('aria-checked', 'true');
});

test('모든 학습 기록 지우기 asks first, forgets every sample and puts estimates back to their base', async ({ page }) => {
  await setup(page, { tasks, estimation: samples });
  await expect(row(page, '메일 보내기').locator('.notice-meta')).toContainText('예상 1시간 15분');
  await openPatterns(page);
  const view = patterns(page);

  await answerDialogs(page, 'cancel', 'ok');
  await view.getByRole('button', { name: '모든 학습 기록 지우기' }).click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect(await calls(page, 'planner_reset_estimation')).toEqual([]);
  await expect(records(page).locator('.patterns-record')).toHaveCount(8);

  await view.getByRole('button', { name: '모든 학습 기록 지우기' }).click();
  await expect(view.locator('.archive-feedback')).toHaveText('학습 기록을 지웠습니다. 학습으로 바뀐 예상 시간은 처음 값으로 돌아갔습니다.');
  expect((await dialogMessages(page))[1]).toBe('모든 학습 기록을 지울까요? 기록 8개가 지워지고, 학습으로 바뀐 예상 시간은 처음 값으로 돌아갑니다. 지운 기록은 되돌릴 수 없고, 이미 확정한 일정은 바뀌지 않습니다.');
  expect(await calls(page, 'planner_reset_estimation')).toEqual([{ reset: { scope: 'all' } }]);
  await expect(view.getByRole('heading', { name: '예상과 실제' })).toBeFocused();
  await expect(view.locator('.patterns-facts dd')).toHaveText(['0개', '낮음 · 0%']);
  await expect(view.locator('.patterns-lean')).toHaveText('아직 기록이 없습니다.');
  await expect(view.getByRole('region', { name: '종류별' })).toContainText('아직 종류별로 모인 기록이 없습니다.');
  await expect(view.getByRole('region', { name: '기록', exact: true })).toContainText('아직 기록이 없습니다.');
  await expect(view.getByRole('button', { name: '모든 학습 기록 지우기' })).toHaveCount(0);

  await view.getByRole('button', { name: '할 일 목록' }).click();
  await expect(row(page, '메일 보내기').locator('.notice-meta')).toContainText('예상 1시간');
  await expect(row(page, '메일 보내기').locator('.notice-meta')).not.toContainText('예상 1시간 15분');
});

test('내 패턴 that fails to load says so and tries again', async ({ page }) => {
  await setup(page, {
    tasks, estimation: samples.slice(0, 2),
    failNext: { planner_get_estimation_profile: { code: 'internal_error', message: '작업을 완료하지 못했습니다. 다시 시도해 주세요.', issues: [] } },
  });
  await page.getByRole('button', { name: '내 패턴', exact: true }).click();
  const view = patterns(page);
  await expect(view.getByRole('alert')).toHaveText('내 패턴을 불러오지 못했습니다. 잠시 뒤 다시 시도해 주세요.다시 시도');
  await view.getByRole('button', { name: '다시 시도' }).click();
  await expect(view.getByRole('alert')).toHaveCount(0);
  // Below three counted samples nothing is compared yet.
  await expect(view.locator('.patterns-facts dd')).toHaveText(['1개', '낮음 · 17%']);
  await expect(view.locator('.patterns-lean')).toHaveText('아직 기록이 부족합니다.');
  await expect(view.getByRole('region', { name: '예상과 실제' })).toContainText('반영된 기록이 3개가 되면 예상과 실제를 비교해 보여 줍니다. 지금은 1개입니다.');
});

test('예상 시간 is saved apart from the task, from its base, and checked before anything is sent', async ({ page }) => {
  await setup(page, { tasks: [task(1, '보고서'), task(2, '메일 보내기', { estimate: plannerEstimate({ p50: 60, p90: 130 }, { p50: 75, p90: 160 }) })] });

  // A task without an estimate: 보통 alone, the spread left to the backend; the task's version stays.
  await page.getByRole('button', { name: '보고서 수정', exact: true }).click();
  const form = page.locator('.task-form');
  await form.locator('.task-more summary').click();
  await expect(form.locator('.task-more summary')).toContainText('예상 시간, 우선순위, 먼저 할 일, 나눠서 하기');
  await expect(usual(page)).toHaveValue('');
  await usual(page).fill('90');
  await expect(form.locator('.task-more summary')).toContainText('예상 1시간 30분');
  await form.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('예상 시간을 저장했습니다.');
  expect(await calls(page, 'planner_set_task_estimate')).toEqual([{ id: id(1), estimate: { p50_minutes: 90 }, expectedVersion: 1 }]);
  expect(await calls(page, 'planner_update_task')).toEqual([]);
  await expect(row(page, '보고서').locator('.notice-meta')).toContainText('예상 1시간 30분');
  expect((await plannerState(page)).tasks[0]).toMatchObject({ version: 1, estimate: { p50_minutes: 90, p90_minutes: 195, method: 'personal', base: { p50_minutes: 90, p90_minutes: 195 } } });

  // Reopened: both numbers; a 넉넉히 below 보통, then an emptied 보통, are refused here.
  await expect(form).toHaveCount(0);
  await page.getByRole('button', { name: '보고서 수정', exact: true }).click();
  await form.locator('.task-more summary').click();
  await expect(usual(page)).toHaveValue('90');
  await expect(roomy(page)).toHaveValue('195');
  await roomy(page).fill('60');
  await form.getByRole('button', { name: '저장', exact: true }).click();
  await expect(form.getByRole('alert')).toHaveText('넉넉하게 잡은 시간은 예상 시간 이상, 100,000분 이하로 정해 주세요.');
  await expect(roomy(page)).toBeFocused();
  await expect(roomy(page)).toHaveAttribute('aria-invalid', 'true');
  await usual(page).fill('');
  await roomy(page).fill('');
  await form.getByRole('button', { name: '저장', exact: true }).click();
  await expect(form.getByRole('alert')).toHaveText('예상 시간은 비울 수 없습니다. 보통 걸리는 시간을 넣어 주세요.');
  await expect(usual(page)).toBeFocused();
  expect(await calls(page, 'planner_set_task_estimate')).toHaveLength(1);

  // The estimate and a field together: the estimate first, then the patch at the same version.
  await usual(page).fill('120');
  await roomy(page).fill('180');
  await form.getByRole('textbox', { name: '제목' }).fill('기말 보고서');
  await form.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  expect((await calls(page, 'planner_set_task_estimate'))[1]).toEqual({ id: id(1), estimate: { p50_minutes: 120, p90_minutes: 180 }, expectedVersion: 1 });
  expect(await calls(page, 'planner_update_task')).toEqual([{ id: id(1), expectedVersion: 1, patch: { title: '기말 보고서' } }]);
  await expect(row(page, '기말 보고서').locator('.notice-meta')).toContainText('예상 2시간');

  // Learning corrected this one: the form starts from the base and says what plans use.
  await expect(form).toHaveCount(0);
  await page.getByRole('button', { name: '메일 보내기 수정', exact: true }).click();
  await form.locator('.task-more summary').click();
  await expect(usual(page)).toHaveValue('60');
  await expect(roomy(page)).toHaveValue('130');
  await expect(form).toContainText('내 패턴을 반영해 지금은 보통 1시간 15분 · 넉넉히 2시간 40분으로 계획합니다.');
  await form.getByRole('button', { name: '저장', exact: true }).click();
  // Nothing changed, nothing sent.
  expect(await calls(page, 'planner_set_task_estimate')).toHaveLength(2);

  // A new task with an estimate: made, then estimated at its first version.
  await expect(form).toHaveCount(0);
  await page.getByRole('button', { name: '할 일 추가' }).click();
  await page.keyboard.insertText('발표 준비');
  await form.locator('.task-more summary').click();
  await usual(page).fill('45');
  await form.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  const made = (await plannerState(page)).tasks.find((item) => item.title === '발표 준비')!;
  expect((await calls(page, 'planner_set_task_estimate'))[2]).toEqual({ id: made.id, estimate: { p50_minutes: 45 }, expectedVersion: 1 });
  await expect(row(page, '발표 준비').locator('.notice-meta')).toContainText('예상 45분');
});

test('계획하기 plans one task at 일정안, asking for its 예상 시간 first when it has none', async ({ page }) => {
  // Just before the morning window's next five minutes: the plan starts at 10:00.
  await page.clock.setFixedTime(new Date('2026-11-24T09:57:00+09:00'));
  await setup(page, {
    availability: mornings,
    tasks: [
      task(1, '보고서', { due_at: '2026-11-27T09:00:00.000Z', estimate: plannerEstimate({ p50: 90, p90: 195 }) }),
      task(2, '책 반납'),
      task(3, '자료 모으기'),
      task(4, '초안 쓰기', { depends_on: [id(3)], estimate: plannerEstimate({ p50: 60, p90: 130 }) }),
    ],
  });

  // With an estimate: straight to 일정안 for the task alone.
  await page.getByRole('button', { name: '보고서 계획하기', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '일정 잡기', exact: true });
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expect(dialog.getByRole('list', { name: '계획 세우기 단계' })).toHaveCount(0);
  await expect(dialog).toContainText('‘보고서’ 할 일로 일정안을 만듭니다. 일정안 하나를 확정하면');
  expect(await calls(page, 'planner_create_plan')).toEqual([{ plan: { scope: { task_ids: [id(1)] }, horizon: { start: '2026-11-24T01:00:00.000Z', end: '2026-11-27T09:00:00.000Z' } } }]);
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await dialog.getByRole('button', { name: '닫기' }).click();
  // Planned: the row names its block and offers no second plan.
  await expect(row(page, '보고서').locator('.notice-meta')).toContainText('다음 블록 11월 24일 (화) 오전 10:00');
  await expect(page.getByRole('button', { name: '보고서 계획하기', exact: true })).toHaveCount(0);

  // Without one: the form opens at 예상 시간, and saving it opens the plan.
  const plan = page.getByRole('button', { name: '책 반납 계획하기', exact: true });
  await plan.click();
  const form = page.locator('.task-form');
  await expect(usual(page)).toBeFocused();
  await expect(form).toContainText('계획하려면 예상 시간이 필요합니다. 보통 걸리는 시간을 넣고 저장하면 일정안을 만듭니다.');
  await form.getByRole('button', { name: '저장하고 계획하기' }).click();
  await expect(form.getByRole('alert')).toHaveText('계획하려면 예상 시간을 넣어 주세요.');
  // Escape gives up and returns to 계획하기.
  await page.keyboard.press('Escape');
  await expect(form).toHaveCount(0);
  await expect(plan).toBeFocused();
  await plan.click();
  await usual(page).fill('30');
  await form.getByRole('button', { name: '저장하고 계획하기' }).click();
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expect(dialog).toContainText('‘책 반납’ 할 일로 일정안을 만듭니다.');
  expect(await calls(page, 'planner_set_task_estimate')).toEqual([{ id: id(2), estimate: { p50_minutes: 30 }, expectedVersion: 1 }]);
  expect((await calls(page, 'planner_create_plan'))[1].plan.scope).toEqual({ task_ids: [id(2)] });
  await dialog.getByRole('button', { name: '닫기' }).click();
  await expect(dialog).toHaveCount(0);

  // A task it waits for joins the plan, and one without an estimate is named as the backend words it.
  await page.getByRole('button', { name: '초안 쓰기 계획하기', exact: true }).click();
  await expect(dialog).toContainText('‘초안 쓰기’ 할 일로 일정안을 만듭니다. 먼저 끝내야 할 할 일 1개도 함께 잡습니다.');
  await expect(dialog.getByRole('alert')).toHaveText('예상 시간이 없는 할 일은 계획할 수 없습니다. 할 일의 수정에서 예상 시간을 넣어 주세요.');
  await expect(dialog.getByRole('button', { name: '다시 시도' })).toBeVisible();
});

test('a task with a block ahead, or waiting for one that has, is not offered 계획하기', async ({ page }) => {
  const plan: PlannerPlan = {
    id: id(0xd1), scope: { task_ids: [id(1)] }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
    horizon: { start: '2026-11-24T00:00:00.000Z', end: '2026-11-27T09:00:00.000Z' }, time_zone: 'Asia/Seoul', candidates: [], version: 2,
    created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
  };
  await setup(page, {
    availability: mornings,
    tasks: [
      task(1, '자료 모으기', { estimate: plannerEstimate({ p50: 60, p90: 130 }) }),
      task(2, '초안 쓰기', { depends_on: [id(1)], estimate: plannerEstimate({ p50: 60, p90: 130 }) }),
      task(3, '책 반납', { estimate: plannerEstimate({ p50: 30, p90: 65 }) }),
      task(4, '끝낸 일', { status: 'done', estimate: plannerEstimate({ p50: 30, p90: 65 }) }),
    ],
    plans: [plan],
    blocks: [{ ...plannerBlock({ id: id(0xe1), plan_version_id: id(0xd2), task_id: id(1), start_at: '2026-11-25T00:00:00.000Z', end_at: '2026-11-25T01:00:00.000Z' }), plan_id: plan.id }],
  });
  await expect(row(page, '자료 모으기').locator('.notice-meta')).toContainText('다음 블록 11월 25일 (수) 오전 9:00');
  await expect(page.getByRole('button', { name: '자료 모으기 계획하기', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '초안 쓰기 계획하기', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '책 반납 계획하기', exact: true })).toBeVisible();
  await page.locator('.task-history summary').click();
  await expect(row(page, '끝낸 일')).toBeVisible();
  await expect(page.getByRole('button', { name: '끝낸 일 계획하기', exact: true })).toHaveCount(0);
  await expect(row(page, '끝낸 일').locator('.notice-meta')).not.toContainText('예상');
});

test('내 패턴 and 예상 시간 fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await setup(page, { tasks, estimation: samples });
  await openPatterns(page);
  const view = patterns(page);
  expect(await view.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  for (const item of await records(page).locator('.patterns-record').all()) {
    expect(await item.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  }
  await sample(page, '자료 조사 11월 23일 (월)').scrollIntoViewIfNeeded();
  await expect(sample(page, '자료 조사 11월 23일 (월)')).toBeInViewport({ ratio: 1 });
  await view.getByRole('button', { name: '할 일 목록' }).click();
  await page.getByRole('button', { name: '자료 조사 수정', exact: true }).click();
  await page.locator('.task-form .task-more summary').click();
  await expect(usual(page)).toBeInViewport();
  const form = page.locator('.task-form');
  expect(await form.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
});
