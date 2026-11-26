import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerTemplate, mockPlanner, plannerEstimate, plannerEstimationSample, plannerGoal, plannerTask, plannerTemplate, plannerTemplateState } from './planner-fixture';
import type { PlannerTask } from '../../src/lib/types';

// Templates saved from goals (DECISIONS D30): 틀로 저장 on a goal of the 할 일
// page (TemplateSave.svelte), the template names in 내 패턴's groups and the
// saved templates listed there to rename or delete (PlannerTemplates.svelte).
// Only the IPC boundary is mocked (planner-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, p50: number, overrides: Partial<PlannerTask> = {}) =>
  plannerTask({ id: id(n), title, estimate: plannerEstimate({ p50, p90: p50 * 2, method: 'template', confidence: 0.6 }), ...overrides });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

const report = [task(1, '자료 조사', 30), task(2, '초안 쓰기', 120, { depends_on: [id(1)], splittable: true }), task(3, '다듬고 검토', 30, { depends_on: [id(2)] })];
const goal = plannerGoal({ id: id(0xc01), title: '기말 보고서', task_ids: report.map((item) => item.id) });
const saved = plannerTemplate({ id: id(0xe01), name: '보고서 틀', stats: { sample_count: 1, mean_ratio: 1.2, p90_ratio: 1.5 } });

const feedback = (page: Page) => page.locator('.planner-tasks .archive-feedback');
const patterns = (page: Page) => page.getByRole('region', { name: '내 패턴', exact: true });
const templates = (page: Page) => page.getByRole('list', { name: '저장한 틀', exact: true });
const saveDialog = (page: Page, title: string) => page.getByRole('dialog', { name: `${title} 틀로 저장`, exact: true });

async function setup(page: Page, options: Parameters<typeof mockPlanner>[1] = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, options);
  await page.goto('/');
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

async function openPatterns(page: Page) {
  await page.getByRole('button', { name: '내 패턴', exact: true }).click();
  await expect(page.getByRole('heading', { name: '내 패턴', exact: true })).toBeFocused();
}

test('틀로 저장 saves a goal\'s plan under the name the person gives', async ({ page }) => {
  await setup(page, { tasks: report, goals: [goal] });
  const trigger = page.getByRole('button', { name: '기말 보고서 틀로 저장', exact: true });
  await expect(trigger).toBeVisible();
  await trigger.click();
  const dialog = saveDialog(page, '기말 보고서');
  await expect(dialog).toBeVisible();
  const name = dialog.getByRole('textbox', { name: '틀 이름', exact: true });
  // The goal's title at first, ready to change.
  await expect(name).toHaveValue('기말 보고서');
  await expect(name).toBeFocused();
  await expect(dialog).toContainText('비슷한 제목으로 계획을 세우면 이 틀로 단계를 채울지 묻습니다.');
  await name.fill('보고서 틀');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(feedback(page)).toHaveText("'보고서 틀' 틀로 저장했습니다. 내 패턴에서 이름을 바꾸거나 지울 수 있습니다.");
  expect(await calls(page, 'planner_save_template')).toEqual([{ template: { goal_id: goal.id, name: '보고서 틀' } }]);
  const [template] = await plannerTemplateState(page);
  expect(template.name).toBe('보고서 틀');
  expect(template.steps.map((step) => [step.key, step.title, step.estimate.p50_minutes, step.depends_on])).toEqual([
    ['s1', '자료 조사', 30, []], ['s2', '초안 쓰기', 120, ['s1']], ['s3', '다듬고 검토', 30, ['s2']],
  ]);

  // 취소 closes without saving.
  await trigger.click();
  await expect(name).toHaveValue('기말 보고서');
  await dialog.getByRole('button', { name: '취소', exact: true }).click();
  await expect(dialog).toBeHidden();
  expect(await calls(page, 'planner_save_template')).toHaveLength(1);
});

test('a goal that cannot be a template is refused inside the popover', async ({ page }) => {
  const short = plannerGoal({ id: id(0xc02), title: '짧은 일', task_ids: [id(4), id(5)] });
  await setup(page, { tasks: [task(4, '준비', 30), task(5, '하기', 60)], goals: [short] });
  await page.getByRole('button', { name: '짧은 일 틀로 저장', exact: true }).click();
  const dialog = saveDialog(page, '짧은 일');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveText('틀에는 할 일이 3개에서 12개 있어야 합니다. 이 목표의 할 일 수를 확인해 주세요.');
  await expect(dialog).toBeVisible();
  const name = dialog.getByRole('textbox', { name: '틀 이름', exact: true });
  await expect(name).toHaveAttribute('aria-invalid', 'true');
  await name.fill('   ');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveText('틀 이름을 입력해 주세요.');
  expect(await plannerTemplateState(page)).toEqual([]);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
});

test('내 패턴 names template groups and lists the saved templates', async ({ page }) => {
  const samples = [
    plannerEstimationSample({ feedback_id: id(0xf01), task_id: id(1), template_id: saved.id, task_kind: 'prep', estimated_p50: 30, actual_focus_min: 36, created_at: '2026-11-21T03:00:00.000Z' }),
    // A template deleted since: its tasks still learn by it.
    plannerEstimationSample({ feedback_id: id(0xf02), task_id: id(2), template_id: id(0xe09), task_kind: 'work', estimated_p50: 60, actual_focus_min: 90, created_at: '2026-11-22T03:00:00.000Z' }),
  ];
  await setup(page, { tasks: report, goals: [goal], templates: [saved], estimation: samples });
  await openPatterns(page);
  const view = patterns(page);
  await expect(view.locator('.patterns-group-title')).toHaveText(['틀 · 보고서 틀', '지운 틀', '준비 단계', '작업 단계']);
  // Only a template still saved can have its learning reset on its own.
  await expect(view.getByRole('button', { name: '이 틀의 기록 지우기' })).toHaveCount(1);
  await expect(view.getByRole('region', { name: '예상 시간에 쓰는 방법' })).toContainText('저장한 틀로 계획한 할 일은 그 틀의 기록이 있으면 그것을 먼저 봅니다.');

  await expect(view.getByRole('heading', { name: '저장한 틀 1개' })).toBeVisible();
  const row = templates(page).getByRole('listitem').filter({ hasText: '보고서 틀' });
  await expect(row.locator('.template-name')).toHaveText('보고서 틀');
  await expect(row.locator('.notice-meta')).toHaveText('단계 3개 11월 20일 (금) 저장 기록 1개');
  await row.getByText('단계 보기').click();
  await expect(row.locator('ol li')).toHaveText(['자료 조사 준비 · 보통 30분', '초안 쓰기 작업 · 보통 2시간', '다듬고 검토 검토 · 보통 30분']);
});

test('a saved template is renamed and deleted from 내 패턴', async ({ page }) => {
  const samples = [plannerEstimationSample({ feedback_id: id(0xf01), task_id: id(1), template_id: saved.id, task_kind: 'prep', estimated_p50: 30, actual_focus_min: 36 })];
  await setup(page, { tasks: report, goals: [goal], templates: [saved], estimation: samples });
  await openPatterns(page);
  const view = patterns(page);
  const status = view.locator('.archive-feedback');

  await view.getByRole('button', { name: '보고서 틀 이름 바꾸기', exact: true }).click();
  const field = view.getByRole('textbox', { name: '새 이름', exact: true });
  await expect(field).toBeFocused();
  await expect(field).toHaveValue('보고서 틀');
  // A blank name stays in the form with the backend's words.
  await field.fill('');
  await view.getByRole('button', { name: '저장', exact: true }).click();
  await expect(view.getByRole('alert')).toHaveText('틀 이름을 입력해 주세요.');
  await field.fill('기말 틀');
  await view.getByRole('button', { name: '저장', exact: true }).click();
  await expect(status).toHaveText("틀 이름을 '기말 틀'(으)로 바꿨습니다.");
  await expect(view.getByRole('button', { name: '기말 틀 이름 바꾸기', exact: true })).toBeFocused();
  await expect(view.locator('.patterns-group-title').first()).toHaveText('틀 · 기말 틀');
  expect((await plannerTemplateState(page))[0]).toMatchObject({ name: '기말 틀', version: 2 });

  // Learning (or another device) moved the template on: the rename is stale.
  await changePlannerTemplate(page, saved.id, { stats: { sample_count: 2, mean_ratio: 1.1, p90_ratio: 1.3 } });
  await view.getByRole('button', { name: '기말 틀 이름 바꾸기', exact: true }).click();
  await view.getByRole('textbox', { name: '새 이름', exact: true }).fill('다른 틀');
  await view.getByRole('button', { name: '저장', exact: true }).click();
  await expect(status).toHaveText('그사이 다른 곳에서 이 틀이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(templates(page).locator('.notice-meta')).toContainText('기록 2개');
  expect((await plannerTemplateState(page))[0]).toMatchObject({ name: '기말 틀', version: 3 });

  // Deleting asks first; the tasks and learning stay, the group goes unnamed.
  await answerDialogs(page, 'cancel', 'ok');
  await view.getByRole('button', { name: '기말 틀 지우기', exact: true }).click();
  expect(await dialogMessages(page)).toEqual(["'기말 틀' 틀을 지울까요? 이 틀로 만든 할 일과 학습 기록은 그대로 남고, 다음 계획 세우기부터 이 틀을 보여 주지 않습니다."]);
  expect(await plannerTemplateState(page)).toHaveLength(1);
  await view.getByRole('button', { name: '기말 틀 지우기', exact: true }).click();
  await expect(status).toHaveText("'기말 틀' 틀을 지웠습니다.");
  await expect(view.getByRole('heading', { name: '저장한 틀', exact: true })).toBeFocused();
  await expect(view.getByText('아직 저장한 틀이 없습니다.')).toBeVisible();
  await expect(view.locator('.patterns-group-title').first()).toHaveText('지운 틀');
  await expect(view.getByRole('button', { name: '이 틀의 기록 지우기' })).toHaveCount(0);
  expect(await plannerTemplateState(page)).toEqual([]);
});

test('templates fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 820 });
  await setup(page, { tasks: report, goals: [goal], templates: [saved] });
  const trigger = page.getByRole('button', { name: '기말 보고서 틀로 저장', exact: true });
  await trigger.click();
  const dialog = saveDialog(page, '기말 보고서');
  await expect(dialog).toBeVisible();
  const box = await dialog.boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(390);
  await page.keyboard.press('Escape');
  await openPatterns(page);
  const actions = templates(page).getByRole('button', { name: '보고서 틀 지우기', exact: true });
  await expect(actions).toBeVisible();
  const actionBox = await actions.boundingBox();
  expect(actionBox!.x + actionBox!.width).toBeLessThanOrEqual(390);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
});
