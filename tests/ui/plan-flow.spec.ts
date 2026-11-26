import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, cybercampusTask, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerAvailability, changePlannerNote, changePlannerTemplate, failPlannerNext, mockPlanner, plannerAiCalls, plannerAvailability, plannerBlock, plannerGoal, plannerIntakeState, plannerNote, plannerNoteState, plannerNoticeReads, plannerPlanState, plannerState, plannerTask, plannerTemplate, releasePlannerAi, releasePlannerNotice } from './planner-fixture';
import { changeAssistant, mockAssistant } from './assistant-fixture';
import type { PlannerError, PlannerPlan } from '../../src/lib/types';

// 계획 세우기 (PlanFlow.svelte): the dialog a 과제, a notice or the 할 일 page
// opens with its title and due filled in. Only the IPC boundary is mocked
// (planner-fixture.ts). It is Tuesday 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, family: 'cybercampus' };
const report = cybercampusTask({ title: '실습 과제 2', course_key: 'A1', category: 'report', item_id: '7', due_at: '2026-11-30T23:59' });
const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;

const flow = (page: Page) => page.getByRole('dialog', { name: '계획 세우기', exact: true });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

// Weekly windows on the given ISO weekdays.
const hours = (days: number[], start: string, end: string) =>
  plannerAvailability({ rules: days.map((weekday) => ({ weekday, start_local: start, end_local: end, kind: 'work' as const })) });
const mornings = hours([1, 2, 3, 4, 5], '09:00', '12:00');

// From the 할 일 page: the title alone, then every question of the first round skipped.
async function toDraft(page: Page, title: string) {
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await page.keyboard.insertText(title);
  await flow(page).getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow(page).getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await flow(page).getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow(page).getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
}

// On to 일정안: the draft approved as it was made.
async function toSchedule(page: Page, title: string) {
  await toDraft(page, title);
  await flow(page).getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(flow(page).getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
}

test('an eClass task plans into a goal: filled in, asked, edited and approved', async ({ page }) => {
  await mockDesktop(page, { sourceList: [board], cybercampusId: '20990001', cybercampusTasks: [report], extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await navigate(page, '과제·마감');
  await page.getByRole('button', { name: '실습 과제 2 계획 세우기', exact: true }).click();

  // The title and the KST due arrive filled in; nothing is stored before 다음.
  const dialog = flow(page);
  const title = dialog.getByRole('textbox', { name: '제목', exact: true });
  await expect(title).toBeFocused();
  await expect(title).toHaveValue('실습 과제 2');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-30');
  await expect(dialog.getByRole('combobox', { name: '시', exact: true })).toHaveValue('11');
  await expect(dialog.getByRole('combobox', { name: '분', exact: true })).toHaveValue('59');
  await expect(dialog.getByRole('button', { name: '오후', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('1정보');
  expect(await plannerIntakeState(page)).toEqual({ goals: [], sessions: [] });

  await dialog.getByRole('textbox', { name: '결과물 (선택)' }).focus();
  await page.keyboard.insertText('실습 보고서');
  await page.keyboard.press('Tab');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const [started] = await calls(page, 'planner_start_intake');
  expect(started).toEqual({ intake: {
    input: { title: '실습 과제 2', due_at: '2026-11-30T14:59:00.000Z', deliverable: '실습 보고서' },
    origin: { kind: 'cybercampus', reference: ['A1', 'report', '7'] },
  } });

  // Known fields are not asked again; five a round. A choice, a fraction and 모름 are answers, a blank one is skipped.
  await expect(dialog.locator('.plan-prompt')).toHaveText([
    '일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', '지금까지 얼마나 해 두었나요?', '이 일에 쓸 시간을 이미 정해 두었나요?',
    '시작하기 전에 먼저 필요한 것이 있나요?', '다른 일과 비교해 얼마나 중요한가요?',
  ]);
  await dialog.getByLabel('다른 일과 비교해 얼마나 중요한가요?').selectOption('2');
  await dialog.getByLabel('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.').selectOption('large');
  await dialog.getByLabel('지금까지 얼마나 해 두었나요?').selectOption('0.25');
  await dialog.getByRole('checkbox', { name: '쓸 시간 확인 모름', exact: true }).check();
  await expect(dialog.getByLabel('이 일에 쓸 시간을 이미 정해 두었나요?')).toBeDisabled();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  const [answered] = await calls(page, 'planner_answer_intake');
  expect(answered.answers).toEqual([
    { question_key: 'estimated_scope', action: 'answer', value: 'large' },
    { question_key: 'current_progress', action: 'answer', value: 0.25 },
    { question_key: 'availability_confirmed', action: 'idk' },
    { question_key: 'prerequisites', action: 'skip' },
    { question_key: 'priority', action: 'answer', value: 2 },
  ]);

  // The manual draft: prep → the work itself (sized by the scope) → review.
  await expect(dialog.getByRole('region', { name: '가정' })).toContainText('쓸 시간 확인: 확인 안 됨(승인 전에 직접 확인)');
  await expect(dialog.getByRole('textbox', { name: '1단계 이름' })).toHaveValue('작업 환경과 자료 준비하기');
  await expect(dialog.getByRole('textbox', { name: '2단계 이름' })).toHaveValue('실습 과제 2');
  await expect(dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' })).toHaveValue('240');
  await expect(dialog.getByRole('spinbutton', { name: '2단계 넉넉히 잡은 시간 (분)' })).toHaveValue('480');
  await expect(dialog.locator('.plan-total')).toContainText('3단계5시간넉넉히 10시간');
  // Three steps is the least a plan has.
  await expect(dialog.getByRole('button', { name: '1단계 빼기' })).toBeDisabled();

  await dialog.getByRole('textbox', { name: '2단계 이름' }).fill('보고서 쓰기');
  await dialog.getByRole('button', { name: '단계 추가' }).click();
  await expect(dialog.getByRole('textbox', { name: '4단계 이름' })).toBeFocused();
  await page.keyboard.insertText('제출하기');
  await dialog.getByRole('combobox', { name: '4단계 종류' }).selectOption('buffer');
  await dialog.getByRole('spinbutton', { name: '4단계 보통 걸리는 시간 (분)' }).fill('10');
  await dialog.getByRole('spinbutton', { name: '4단계 넉넉히 잡은 시간 (분)' }).fill('20');
  const more = dialog.getByRole('button', { name: '4단계 자세히' });
  await more.click();
  await expect(more).toHaveAttribute('aria-expanded', 'true');
  await dialog.getByRole('checkbox', { name: '3단계 · 완료 기준에 맞춰 검토하기' }).check();
  await dialog.getByRole('checkbox', { name: '여러 번에 나눠서 해도 됨' }).uncheck();
  await expect(dialog.locator('.plan-total')).toContainText('4단계5시간 10분넉넉히 10시간 20분');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();

  await expect(dialog.getByRole('heading', { name: '할 일 4개를 만들었습니다' })).toBeFocused();
  await expect(dialog.getByRole('list', { name: '만든 할 일' }).locator('li')).toHaveText(['작업 환경과 자료 준비하기', '보고서 쓰기', '완료 기준에 맞춰 검토하기', '제출하기']);
  // Without weekly hours 일정안 says what is missing instead of planning.
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('4일정안');
  await expect(dialog.getByRole('region', { name: '가용 시간을 먼저 정해 주세요' })).toContainText('주간 가용 시간이 없어 일정안을 만들지 못했습니다.');
  expect(await calls(page, 'planner_create_plan')).toEqual([]);
  // The edits were saved before the approval read the draft.
  const [saved] = await calls(page, 'planner_update_draft');
  expect(saved.expectedVersion).toBe(2);
  expect(saved.patch.steps.map((step: any) => [step.key, step.title, step.kind, step.depends_on, step.splittable])).toEqual([
    ['s1', '작업 환경과 자료 준비하기', 'prep', [], false], ['s2', '보고서 쓰기', 'work', ['s1'], true],
    ['s3', '완료 기준에 맞춰 검토하기', 'review', ['s2'], false], ['s4', '제출하기', 'buffer', ['s3'], false],
  ]);
  expect((await calls(page, 'planner_approve_draft'))).toEqual([{ id: expect.any(String), expectedVersion: 3 }]);
  const { tasks } = await plannerState(page);
  expect(tasks.map((task) => task.title)).toEqual(['작업 환경과 자료 준비하기', '보고서 쓰기', '완료 기준에 맞춰 검토하기', '제출하기']);
  for (const task of tasks) expect(task).toMatchObject({ due_at: '2026-11-30T14:59:00.000Z', priority: 2, origin: { kind: 'cybercampus', reference: ['A1', 'report', '7'] } });

  // 할 일 shows the goal's tasks in step order, ahead of (and out of) the due groups.
  await dialog.getByRole('button', { name: '할 일에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
  await expect(page.locator('.task-section h2')).toHaveText(['실습 과제 2 4개']);
  await expect(page.getByRole('list', { name: '실습 과제 2', exact: true }).locator('.task-title'))
    .toHaveText(['작업 환경과 자료 준비하기', '보고서 쓰기', '완료 기준에 맞춰 검토하기', '제출하기']);
  await expect(page.getByRole('list', { name: '실습 과제 2', exact: true })).toContainText('사이버캠퍼스 과제에서 만듦');
});

test('a notice plans from a date row or its header, linked to the notice', async ({ page }) => {
  const date = { document_id: 1, title: '한국어 공지 01', kind: 'deadline' as const };
  await mockDesktop(page, { extensions: { planner: true }, noticeDates: [
    { ...date, ordinal: 0, day: '2026-11-20', time: null, label: '1차 신청 마감' },
    { ...date, ordinal: 1, day: '2026-11-28', time: '18:00', label: '신청 마감' },
    { ...date, ordinal: 2, day: '2026-12-05', time: '24:00', label: '서류 마감' },
  ] });
  await mockPlanner(page);
  await page.goto('/');
  await page.getByRole('button', { name: '받은 소식', exact: true }).click();
  await page.locator('#notice-1').click();
  const dates = page.getByRole('region', { name: /공지 속 날짜/ });

  // A date row: its label and the notice's title, due at its time.
  const row = dates.getByRole('button', { name: '신청 마감 계획 세우기', exact: true });
  await row.click();
  await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toHaveValue('신청 마감 · 한국어 공지 01');
  await expect(flow(page).getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await expect(flow(page).getByRole('combobox', { name: '시', exact: true })).toHaveValue('6');
  // Closing before 다음 asks nothing and leaves nothing, and Escape stays in the dialog.
  await page.keyboard.press('Escape');
  await expect(flow(page)).toHaveCount(0);
  await expect(row).toBeFocused();
  await expect(page.locator('.reader-header h2')).toHaveText('한국어 공지 01');
  expect(await dialogMessages(page)).toEqual([]);
  expect(await plannerIntakeState(page)).toEqual({ goals: [], sessions: [] });

  // "밤 12시" is the whole day.
  await dates.getByRole('button', { name: '서류 마감 계획 세우기', exact: true }).click();
  await expect(flow(page).getByLabel('마감 날짜 (선택)')).toHaveValue('2026-12-05');
  await expect(flow(page).getByRole('combobox', { name: '시', exact: true })).toHaveValue('');
  await flow(page).getByRole('button', { name: '닫기', exact: true }).click();

  // The header: the notice's title, due at the nearest deadline still ahead.
  await page.getByRole('button', { name: '이 공지로 계획 세우기', exact: true }).click();
  await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toHaveValue('한국어 공지 01');
  await expect(flow(page).getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await flow(page).getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow(page).getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(session).toMatchObject({ state: 'clarification', origin: { kind: 'notice', reference: ['computing-updates', '551681'] },
    input: { title: '한국어 공지 01', due_at: '2026-11-28T09:00:00.000Z' } });

  // Once there is a session, closing asks first; declining keeps the dialog as it was.
  await page.keyboard.press('Escape');
  await expect.poll(() => dialogMessages(page)).toEqual(['계획 세우기를 그만둘까요? 지금까지 답한 내용과 단계는 남지 않고 할 일도 만들지 않습니다.']);
  await expect(flow(page).getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeVisible();
  await answerDialogs(page, 'ok');
  await flow(page).getByRole('button', { name: '닫기', exact: true }).click();
  await expect(flow(page)).toHaveCount(0);
  await expect(page.locator('.reader-header h2')).toHaveText('한국어 공지 01');
  expect((await plannerIntakeState(page)).sessions.map((item) => item.state)).toEqual(['cancelled']);
});

test('closing before approval leaves no tasks, and its goal stays off 할 일', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  // 다음 waits for a title.
  await expect(dialog.getByRole('button', { name: '다음', exact: true })).toBeDisabled();
  await page.keyboard.insertText('기말 보고서');
  await page.keyboard.press('Enter');

  // Without a due in the first stage the round asks for it; a day alone is its last minute.
  await expect(dialog.locator('.plan-prompt')).toHaveText(['결과물로 무엇을 내야 하나요?', '마감은 언제인가요?',
    '일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', '지금까지 얼마나 해 두었나요?', '이 일에 쓸 시간을 이미 정해 두었나요?']);
  await dialog.getByLabel('마감은 언제인가요?').fill('2026-12-01');
  await expect(dialog).toContainText('시간을 고르지 않으면 그날 오후 11:59로 잡습니다.');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  const [answered] = await calls(page, 'planner_answer_intake');
  expect(answered.answers).toEqual([
    { question_key: 'deliverable', action: 'skip' }, { question_key: 'due_at', action: 'answer', value: '2026-12-01T14:59:00.000Z' },
    { question_key: 'estimated_scope', action: 'skip' }, { question_key: 'current_progress', action: 'skip' }, { question_key: 'availability_confirmed', action: 'skip' },
  ]);

  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('button', { name: '계획 세우기', exact: true })).toBeFocused();
  const state = await plannerIntakeState(page);
  expect(state.sessions.map((item) => item.state)).toEqual(['cancelled']);
  expect(state.goals.map((goal) => [goal.title, goal.task_ids])).toEqual([['기말 보고서', []]]);
  expect((await plannerState(page)).tasks).toEqual([]);
  expect(await calls(page, 'planner_approve_draft')).toEqual([]);
  // The goal without tasks is not a group.
  await expect(page.getByRole('list', { name: '기말 보고서', exact: true })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: '남은 할 일이 없습니다' })).toBeVisible();
});

test('할 일 puts each goal first with its open tasks in step order', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [
      plannerTask({ id: id(1), title: '자료 모으기' }),
      plannerTask({ id: id(2), title: '초안 쓰기', due_at: '2026-11-25T09:00:00.000Z' }),
      plannerTask({ id: id(3), title: '발표 연습', status: 'done' }),
      plannerTask({ id: id(4), title: '책 정리', due_at: '2026-11-25T09:00:00.000Z' }),
    ],
    goals: [
      plannerGoal({ id: id(0xc1), title: '졸업 프로젝트', created_at: '2026-11-13T12:00:00.000Z', task_ids: [id(1), id(2), id(9)] }),
      // Cancelled before approval, or every task finished: nothing to show.
      plannerGoal({ id: id(0xc2), title: '빈 목표', created_at: '2026-11-14T12:00:00.000Z', task_ids: [] }),
      plannerGoal({ id: id(0xc3), title: '끝난 발표', created_at: '2026-11-15T12:00:00.000Z', task_ids: [id(3)] }),
    ],
  });
  await page.goto('/');
  await openTodos(page);
  await expect(page.locator('.task-section h2')).toHaveText(['졸업 프로젝트 2개', '내일 1개']);
  await expect(page.getByRole('list', { name: '졸업 프로젝트', exact: true }).locator('.task-title')).toHaveText(['자료 모으기', '초안 쓰기']);
  await expect(page.getByRole('list', { name: '내일', exact: true }).locator('.task-title')).toHaveText(['책 정리']);
  await expect(page.getByRole('list', { name: '빈 목표', exact: true })).toHaveCount(0);
  await expect(page.getByRole('list', { name: '끝난 발표', exact: true })).toHaveCount(0);
});

test('a draft the backend refuses shows each problem at its step, and a stale session is read again', async ({ page }) => {
  const stale: PlannerError = { code: 'version_conflict', message: '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.', issues: [] };
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { failNext: { planner_approve_draft: stale } });
  await page.goto('/');
  await toDraft(page, '기말 보고서');
  const dialog = flow(page);

  // No review or buffer step, and a step over 240 minutes.
  await dialog.getByRole('combobox', { name: '3단계 종류' }).selectOption('work');
  await dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' }).fill('300');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.locator('.plan-step').nth(1).getByRole('alert')).toHaveText('한 단계가 240분을 넘지 않게 나눠 주세요.');
  await expect(dialog.locator('.plan-body > .plan-issue')).toHaveText(['마감 전에 검토나 여유 단계를 하나 이상 넣어 주세요.']);
  await expect(dialog.locator('.plan-body > .archive-error').first()).toHaveText('고칠 곳이 있습니다. 표시한 단계를 확인해 주세요.');
  expect(await calls(page, 'planner_approve_draft')).toEqual([]);

  await dialog.getByRole('combobox', { name: '3단계 종류' }).selectOption('review');
  await dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' }).fill('200');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  // The save went through; the approval met a session changed elsewhere and read it again.
  await expect(dialog.getByRole('alert')).toHaveText('그사이 다른 곳에서 이 계획 세우기가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' })).toHaveValue('200');
  expect(await calls(page, 'planner_get_intake')).toHaveLength(1);
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '할 일 3개를 만들었습니다' })).toBeVisible();
  // The refused save and the one that went through; the reread draft matched what was shown, so the retry saved nothing.
  expect(await calls(page, 'planner_update_draft')).toHaveLength(2);
  expect((await plannerState(page)).tasks.map((task) => task.title)).toEqual(['작업 환경과 자료 준비하기', '기말 보고서', '완료 기준에 맞춰 검토하기']);
  // Approval wrote tasks: the page behind reads them again.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(page.getByRole('list', { name: '기말 보고서', exact: true }).locator('.task-title')).toHaveCount(3);
});

test('without the planner no screen offers 계획 세우기', async ({ page }) => {
  await mockDesktop(page, { sourceList: [board], cybercampusId: '20990001', cybercampusTasks: [report],
    noticeDates: [{ document_id: 1, ordinal: 0, title: '한국어 공지 01', day: '2026-11-28', time: null, label: '신청 마감', kind: 'deadline' }] });
  await mockPlanner(page);
  await page.goto('/');
  await navigate(page, '과제·마감');
  await expect(page.getByText('실습 과제 2')).toBeVisible();
  await expect(page.getByRole('button', { name: /계획 세우기/ })).toHaveCount(0);
  await page.getByRole('button', { name: '받은 소식', exact: true }).click();
  await page.locator('#notice-1').click();
  await expect(page.getByRole('region', { name: /공지 속 날짜/ })).toContainText('신청 마감');
  await expect(page.getByRole('button', { name: /계획 세우기/ })).toHaveCount(0);
});

test('the dialog fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await toDraft(page, '기말 보고서');
  const box = await flow(page).boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(600);
  // The step rows wrap instead of scrolling sideways.
  const body = flow(page).locator('.plan-body');
  expect(await body.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  await expect(flow(page).getByRole('textbox', { name: '1단계 이름' })).toBeInViewport();
});

test('with weekly hours the approval goes on to 일정안: compared, picked, approved, then 오늘', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: mornings });
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByLabel('마감 날짜 (선택)').fill('2026-12-01');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();

  // The goal is planned from now until its due (the whole of 12월 1일), every policy.
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('4일정안');
  await expect(dialog).toContainText('할 일 3개를 만들었습니다.');
  const [{ goals: [goal] }, [made]] = [await plannerIntakeState(page), await calls(page, 'planner_create_plan')];
  expect(made).toEqual({ plan: { scope: { goal_id: goal.id }, horizon: { start: '2026-11-24T01:00:00.000Z', end: '2026-12-01T15:00:00.000Z' } } });

  // A card per candidate: its way, the day it ends, the figures and its risk in words; the one that can be approved first is picked.
  const options = dialog.getByRole('radiogroup', { name: '일정안' });
  const [front, balanced] = [options.getByRole('radio', { name: '앞당겨 끝내기' }), options.getByRole('radio', { name: '고르게 나누기' })];
  await expect(options.getByRole('radio')).toHaveCount(2);
  await expect(front).toBeChecked();
  const cards = options.locator('.plan-option');
  await expect(cards.nth(0)).toContainText('되도록 일찍 끝내 마감까지 여유를 넉넉히 둡니다.');
  await expect(cards.nth(0).locator('.plan-figure')).toHaveText(['끝나는 날11월 25일 (수)', '마감까지 여유6일 13시간', '하루 최대1시간 50분', '할 일 전환2번', '나눈 날2일']);
  await expect(cards.nth(0).locator('.plan-option-risk')).toHaveText('넉넉하게 잡은 시간까지 모두 들어갑니다.');
  await expect(cards.nth(1).locator('.plan-option-lead')).toHaveText('하루 부담이 가장 적음');
  await expect(cards.nth(1).locator('.plan-figure').nth(2)).toHaveText('하루 최대1시간 30분');
  // The third policy laid the work out like the first.
  await expect(dialog.locator('.plan-options-note')).toHaveText('같은 일정안이 나와 3개 가운데 2개만 보입니다.');

  // The picked candidate's blocks by day, and the scheduler's reasons in Korean.
  const picked = dialog.getByRole('region', { name: '앞당겨 끝내기 · 블록 4개' });
  await expect(picked.getByRole('list', { name: '11월 24일 (화)' }).locator('li')).toHaveText(['오전 10:00–11:00작업 환경과 자료 준비하기', '오전 11:10–오후 12:00기말 보고서']);
  await expect(picked.getByRole('list', { name: '11월 25일 (수)' }).locator('li')).toHaveText(['오전 9:00–9:10기말 보고서', '오전 9:20–10:20완료 기준에 맞춰 검토하기']);
  await expect(picked.getByRole('list', { name: '이렇게 짠 이유' }).locator('li')).toHaveText(['필요한 3시간 가운데 3시간을 블록 4개에 넣었습니다.', '지켜야 할 규칙을 모두 지켰습니다.']);

  // Arrows move the choice.
  await front.focus();
  await page.keyboard.press('ArrowRight');
  await expect(balanced).toBeChecked();
  const other = dialog.getByRole('region', { name: '고르게 나누기 · 블록 4개' });
  await expect(other.getByRole('list', { name: '11월 24일 (화)' }).locator('li')).toHaveText(['오전 10:00–11:00작업 환경과 자료 준비하기', '오전 11:10–11:40기말 보고서']);

  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await expect(dialog).toContainText('‘고르게 나누기’ 일정안으로 블록 4개를 잡았습니다. 첫 블록은 11월 24일 (화) 오전 10:00에 시작합니다.');
  const { plans: [plan], blocks } = await plannerPlanState(page);
  const chosen = plan.candidates.find((candidate) => candidate.policy === 'balanced')!;
  expect(await calls(page, 'planner_approve_candidate')).toEqual([{ planId: plan.id, candidateId: chosen.id, availabilityVersion: 1 }]);
  expect(plan.status).toBe('active');
  expect(blocks.map((block) => [block.task_id, block.start_at, block.end_at, block.status])).toEqual(chosen.blocks.map((block) => [block.task_id, block.start_at, block.end_at, 'planned']));

  // 오늘 next: the dialog closes on the 오늘 page.
  await dialog.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('button', { name: '오늘', exact: true })).toHaveAttribute('aria-current', 'page');
  expect(await dialogMessages(page)).toEqual([]);
});

test('hours changed meanwhile make the candidates again before one is approved, in 24-hour time', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  await mockPlanner(page, { availability: mornings });
  await page.goto('/');
  await toSchedule(page, '기말 보고서');
  const dialog = flow(page);
  await expect(dialog.getByRole('region', { name: '앞당겨 끝내기 · 블록 4개' }).getByRole('list', { name: '11월 24일 (화)' }).locator('li'))
    .toHaveText(['10:00–11:00작업 환경과 자료 준비하기', '11:10–12:00기말 보고서']);
  await dialog.getByRole('radio', { name: '고르게 나누기' }).check();

  // Another device adds a Tuesday afternoon: the approval meets the new hours, so the candidates are made again and the pick is kept.
  await changePlannerAvailability(page, { rules: [...mornings.rules, { weekday: 2, start_local: '13:00', end_local: '18:00', kind: 'work' }] });
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('그사이 가용 시간이나 약속이 바뀌어 일정안을 다시 만들었습니다. 확인한 뒤 다시 골라 주세요.');
  const [plan] = (await plannerPlanState(page)).plans;
  expect(await calls(page, 'planner_regenerate_plan')).toEqual([{ id: plan.id, expectedVersion: 1 }]);
  expect(plan.availability_version).toBe(2);
  await expect(dialog.getByRole('radio', { name: '고르게 나누기' })).toBeChecked();
  // The first way now ends the same day.
  await expect(dialog.locator('.plan-option').nth(0).locator('.plan-option-lead')).toHaveText('가장 빨리 끝남');
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toHaveCount(0);

  // 다시 만들기 makes them from the hours as they are now.
  await dialog.getByRole('button', { name: '일정안 다시 만들기' }).click();
  await expect(dialog.locator('.archive-feedback')).toHaveText('지금 가용 시간과 약속으로 일정안을 다시 만들었습니다.');
  await expect(dialog.getByRole('alert')).toHaveCount(0);
  expect((await calls(page, 'planner_regenerate_plan')).at(-1)).toEqual({ id: plan.id, expectedVersion: 2 });

  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await expect(dialog).toContainText('첫 블록은 11월 24일 (화) 10:00에 시작합니다.');
  const approvals = await calls(page, 'planner_approve_candidate');
  expect(approvals.map((call: any) => call.availabilityVersion)).toEqual([1, 2]);
  // After approval nothing is left to cancel: closing asks nothing.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await dialogMessages(page)).toEqual([]);
  expect((await plannerIntakeState(page)).sessions.map((item) => item.state)).not.toContain('cancelled');
});

test('without weekly hours 정보 says so first and opens 설정 › 계획 before anything is stored', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  const note = dialog.getByRole('region', { name: '가용 시간을 먼저 정해 주세요' });
  await expect(note).toContainText('단계를 승인하면 할 일은 만들지만, 주간 가용 시간이 없으면 일정안은 만들지 못합니다.');
  await note.getByRole('button', { name: '설정 › 계획 열기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 3, name: '가용 시간', exact: true })).toBeVisible();
  await expect(page.locator('#settings-pane-title')).toBeFocused();
  expect(await dialogMessages(page)).toEqual([]);
  expect(await plannerIntakeState(page)).toEqual({ goals: [], sessions: [] });
});

test('hours too short for the goal are named, and a candidate missing time cannot be approved', async ({ page }) => {
  // One hour on Tuesdays: two in the fortnight, for three hours of work.
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: hours([2], '10:00', '11:00') });
  await page.goto('/');
  await toSchedule(page, '기말 보고서');
  const dialog = flow(page);
  await expect(dialog.getByRole('region', { name: '가용 시간이 1시간 모자랍니다' })).toContainText('어느 일정안에도 모든 단계를 넣을 수 없습니다.');
  await expect(dialog.getByRole('radio')).toHaveCount(1);
  await expect(dialog.getByRole('radio', { name: '앞당겨 끝내기' })).toBeChecked();
  await expect(dialog.locator('.plan-option-risk')).toHaveText('1시간은 넣을 자리가 없습니다.');
  await expect(dialog.locator('.plan-options-note')).toHaveText('같은 일정안이 나와 3개 가운데 1개만 보입니다.');
  await expect(dialog.getByRole('list', { name: '이렇게 짠 이유' }).locator('li')).toHaveText([
    '필요한 3시간 가운데 2시간을 블록 2개에 넣었습니다.', '지켜야 할 규칙에 어긋나는 곳이 1건 있어 이 일정안은 그대로 확정할 수 없습니다.',
    '“완료 기준에 맞춰 검토하기” 할 일에 1시간이 모자랍니다.', '넣지 못한 시간은 1시간입니다.', '가용 시간이 1시간 모자랍니다.',
  ]);
  await expect(dialog.getByRole('button', { name: '이 일정으로 확정' })).toBeDisabled();

  // Escape after the tasks exist closes without asking: the tasks and the unapproved plan stay.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect(await dialogMessages(page)).toEqual([]);
  expect((await plannerState(page)).tasks).toHaveLength(3);
  const { plans, blocks } = await plannerPlanState(page);
  expect([plans.map((plan) => plan.status), blocks]).toEqual([['draft'], []]);
  await expect(page.getByRole('list', { name: '기말 보고서', exact: true }).locator('.task-title')).toHaveCount(3);
});

test('an approval the backend refuses names each broken rule, and a candidate gone meanwhile is read again', async ({ page }) => {
  const step = (n: number) => id(0xb00 + n);
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: mornings, failNext: { planner_approve_candidate: {
    code: 'constraint_violation', message: '일정이 다른 일정이나 시간 조건과 맞지 않습니다. 일정안을 다시 만들어 주세요.', issues: [],
    violations: [
      { code: 'H2', task_id: step(2), message_code: 'h2_outside_availability', params: { endAt: '2026-11-24T13:00:00.000Z', startAt: '2026-11-24T12:00:00.000Z', taskId: step(2) } },
      { code: 'H6', task_id: null, message_code: 'h6_daily_focus_exceeded', params: { date: '2026-11-25', maxDailyFocusMin: 240, totalMin: 300 } },
      { code: 'H7', task_id: id(0xfff), message_code: 'h7_deficit', params: { shortMin: 12.5, taskId: id(0xfff) } },
      { code: 'H9', task_id: null, message_code: 'h9_unknown', params: {} },
    ],
  } } });
  await page.goto('/');
  await toSchedule(page, '기말 보고서');
  const dialog = flow(page);
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('일정이 다른 일정이나 시간 조건과 맞지 않습니다. 일정안을 다시 만들어 주세요.');
  await expect(dialog.getByRole('list', { name: '맞지 않는 규칙' }).locator('li')).toHaveText([
    '“기말 보고서” 할 일의 블록(11월 24일 (화) 오후 9:00–10:00)이 가용 시간 밖에 있습니다.',
    '11월 25일 (수) 집중 시간(5시간)이 하루 한도(4시간)를 넘습니다.',
    '어떤 할 일에 13분이 모자랍니다.',
    '일정이 지켜야 할 규칙에 맞지 않습니다.',
  ]);

  // The candidates were made again elsewhere: the plan is read again and the rules broken before are gone.
  await failPlannerNext(page, 'planner_approve_candidate', { code: 'not_found', message: '고른 일정안이 그사이 다시 만들어졌습니다. 일정안을 다시 불러와 주세요.', issues: [] });
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('그사이 다른 곳에서 일정안이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 골라 주세요.');
  await expect(dialog.getByRole('list', { name: '맞지 않는 규칙' })).toHaveCount(0);
  expect(await calls(page, 'planner_get_plan')).toHaveLength(1);
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  expect(await calls(page, 'planner_approve_candidate')).toHaveLength(3);
});

test('일정안 fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: mornings });
  await page.goto('/');
  await toSchedule(page, '기말 보고서');
  const dialog = flow(page);
  const box = await dialog.boundingBox();
  expect(box!.x + box!.width).toBeLessThanOrEqual(600);
  const body = dialog.locator('.plan-body');
  expect(await body.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  // The cards wrap to the width and their figures stay inside them.
  const edge = await body.evaluate((node) => node.getBoundingClientRect().right);
  for (const card of await dialog.locator('.plan-option').all()) {
    expect((await card.boundingBox())!.x + (await card.boundingBox())!.width).toBeLessThanOrEqual(edge);
    expect(await card.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  }
  await expect(dialog.getByRole('button', { name: '이 일정으로 확정' })).toBeInViewport();
});

test('일정 잡기 schedules a goal 할 일 already holds; a goal with a block ahead names it instead', async ({ page }) => {
  // After the morning hours: the next free time is tomorrow.
  await page.clock.setFixedTime(new Date('2026-11-24T12:30:00+09:00'));
  // 발표 준비 is scheduled already: its block is under way.
  const talk: PlannerPlan = {
    id: id(0xd1), scope: { goal_id: id(0xc2) }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
    horizon: { start: '2026-11-24T00:00:00.000Z', end: '2026-11-26T09:00:00.000Z' }, time_zone: 'Asia/Seoul', candidates: [], version: 2,
    created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
  };
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, {
    tasks: [
      plannerTask({ id: id(1), title: '자료 모으기', due_at: '2026-11-27T09:00:00.000Z' }),
      plannerTask({ id: id(2), title: '초안 쓰기', due_at: '2026-11-30T09:00:00.000Z', depends_on: [id(1)] }),
      plannerTask({ id: id(3), title: '발표 연습', due_at: '2026-11-26T09:00:00.000Z' }),
    ],
    goals: [
      plannerGoal({ id: id(0xc1), title: '졸업 프로젝트', created_at: '2026-11-15T12:00:00.000Z', task_ids: [id(1), id(2)] }),
      plannerGoal({ id: id(0xc2), title: '발표 준비', created_at: '2026-11-14T12:00:00.000Z', task_ids: [id(3)] }),
    ],
    plans: [talk],
    blocks: [{ ...plannerBlock({ id: id(0xe1), plan_version_id: id(0xd2), task_id: id(3), start_at: '2026-11-24T03:00:00.000Z', end_at: '2026-11-24T04:00:00.000Z' }), plan_id: talk.id }],
  });
  await page.goto('/');
  await openTodos(page);
  const next = (name: string) => page.locator('.task-section').filter({ has: page.getByRole('list', { name, exact: true }) }).locator('.goal-next');
  await expect(next('발표 준비')).toHaveText('지금 블록 진행 중');
  await expect(page.getByRole('button', { name: '발표 준비 일정 잡기' })).toHaveCount(0);

  // Closed without hours: 일정 잡기 opens at 일정안 for the goal and says why there is none.
  const schedule = page.getByRole('button', { name: '졸업 프로젝트 일정 잡기' });
  await schedule.click();
  const dialog = page.getByRole('dialog', { name: '일정 잡기', exact: true });
  await expect(dialog.getByRole('heading', { name: '일정을 잡지 못했습니다' })).toBeFocused();
  await expect(dialog.getByRole('list', { name: '계획 세우기 단계' })).toHaveCount(0);
  await expect(dialog).toContainText('‘졸업 프로젝트’의 할 일 2개는 그대로 있습니다.');
  await expect(dialog.getByRole('list', { name: '할 일', exact: true }).locator('li')).toHaveText(['자료 모으기', '초안 쓰기']);
  await expect(dialog.getByRole('region', { name: '가용 시간을 먼저 정해 주세요' })).toContainText('주간 가용 시간이 없어 일정안을 만들지 못했습니다. 할 일은 그대로 남습니다.');
  expect(await calls(page, 'planner_create_plan')).toEqual([]);
  await dialog.getByRole('button', { name: '닫기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(schedule).toBeFocused();

  // With weekly hours the goal is planned from now to its latest due, and approved as in 계획 세우기.
  await changePlannerAvailability(page, { rules: mornings.rules });
  await schedule.click();
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expect(dialog).toContainText('‘졸업 프로젝트’의 남은 할 일 2개로 일정안을 만듭니다.');
  expect(await calls(page, 'planner_create_plan')).toEqual([{ plan: { scope: { goal_id: id(0xc1) }, horizon: { start: '2026-11-24T03:30:00.000Z', end: '2026-11-30T09:00:00.000Z' } } }]);
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await expect(dialog).toContainText('첫 블록은 11월 25일 (수) 오전 9:00에 시작합니다.');
  await dialog.getByRole('button', { name: '닫기' }).click();
  await expect(dialog).toHaveCount(0);

  // Scheduled: its heading names the next block, and 일정 잡기 is gone so the goal is not planned twice.
  await expect(next('졸업 프로젝트')).toHaveText('다음 블록 11월 25일 (수) 오전 9:00');
  await expect(schedule).toHaveCount(0);
  const { plans } = await plannerPlanState(page);
  expect(plans.map((plan) => [plan.scope, plan.status])).toEqual([[{ goal_id: id(0xc2) }, 'active'], [{ goal_id: id(0xc1) }, 'active']]);
  expect(await dialogMessages(page)).toEqual([]);
});

// ---- With the AI 도우미 (PHASE3-PLAN §2.3, C18) ----

const DEEPSEEK = 'https://api.deepseek.com';
// The AI 도우미 ready: a model, a key for DeepSeek's origin and consent for its host.
const ready = { model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' } };

// From the 할 일 page to the first round of an intake titled `title`.
async function toQuestions(page: Page, title: string) {
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await page.keyboard.insertText(title);
  await flow(page).getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow(page).getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
}

// Every question skipped: an AI session waits while the AI writes the draft.
async function toWait(page: Page, title: string) {
  await toQuestions(page, title);
  await flow(page).getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow(page).getByRole('heading', { name: 'AI가 단계를 나누고 있습니다' })).toBeFocused();
}

test('with the AI 도우미 the questions end in the AI’s draft, shown as its suggestion and approved like any', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { intakeAi: { hold: true } });
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);

  // 정보 says who writes the draft, and where the words go, before anything is sent.
  const line = dialog.getByRole('region', { name: 'AI 도우미가 단계 초안을 만듭니다' });
  await expect(line).toContainText('질문에 답하면 적은 내용을 api.deepseek.com에 보내 단계 초안을 받습니다. 초안은 제안이니');
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  // Starting sends nothing: the session is an AI one, waiting for nothing yet.
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ manual: false, error: null, ai_waiting: false, state: 'clarification' });
  expect(await plannerAiCalls(page)).toBe(0);
  await expect(dialog.locator('.plan-mode')).toContainText('단계를 나눌 때 AI 도우미가 초안을 만듭니다. 받는 곳 api.deepseek.com');

  // The answers that end the interview wait for the AI, with time passing and a way out.
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: 'AI가 단계를 나누고 있습니다' })).toBeFocused();
  await expect(dialog.getByRole('timer')).toHaveText(/^\d+초 지났습니다$/);
  await expect(dialog.getByRole('button', { name: '직접 쓰기로 바꾸기' })).toBeVisible();
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('2질문');
  expect(await plannerAiCalls(page)).toBe(1);
  expect((await plannerIntakeState(page)).sessions[0].ai_waiting).toBe(true);

  await releasePlannerAi(page);
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin .plan-tag')).toHaveText('AI 초안');
  await expect(dialog.locator('.plan-origin')).toContainText('AI 도우미가 만든 제안입니다. 단계와 시간을 확인하고 내 일에 맞게 고쳐 주세요.');
  await expect(dialog.getByRole('textbox', { name: '2단계 이름' })).toHaveValue('초안 쓰기');
  await expect(dialog.getByRole('region', { name: '확인할 것' })).toContainText('제출 형식을 확인해 주세요.');
  // Without notes the draft cites none.
  await expect(dialog.getByRole('region', { name: '노트 근거' })).toHaveCount(0);

  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '할 일 4개를 만들었습니다' })).toBeFocused();
  await expect(dialog.getByRole('list', { name: '만든 할 일' }).locator('li')).toHaveText(['자료와 요구 사항 정리하기', '초안 쓰기', '고쳐 쓰기', '제출 전 검토하기']);
});

test('직접 쓰기로 바꾸기 stops the AI while it works, and the manual draft goes on', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { intakeAi: { hold: true } });
  await page.goto('/');
  await toWait(page, '기말 보고서');
  const dialog = flow(page);
  await dialog.getByRole('button', { name: '직접 쓰기로 바꾸기' }).click();

  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin .plan-tag')).toHaveText('직접');
  await expect(dialog.locator('.plan-origin')).toContainText('직접 쓰기로 바꿔 기본 단계로 시작합니다. 내 일에 맞게 고쳐 주세요.');
  await expect(dialog.getByRole('textbox', { name: '1단계 이름' })).toHaveValue('작업 환경과 자료 준비하기');
  // 직접 쓰기 named the version the answers moved to, and stopped the call.
  const [answered] = await calls(page, 'planner_answer_intake');
  expect(await calls(page, 'planner_manual_intake')).toEqual([{ id: answered.id, expectedVersion: 2 }]);
  expect(await plannerAiCalls(page)).toBe(0);
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ manual: true, error: { code: 'ai_cancelled' }, ai_waiting: false });

  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '할 일 3개를 만들었습니다' })).toBeFocused();
});

test('a call cut off offers 다시 시도; a failed call and a used-up budget leave the manual draft', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { intakeAi: { hold: true } });
  await page.goto('/');
  await toWait(page, '기말 보고서');
  const dialog = flow(page);

  // A backup or an exit cut the call off: the session says so and can run it again.
  await releasePlannerAi(page, 'interrupted');
  await expect(dialog.getByRole('heading', { name: 'AI가 단계를 나누다 멈췄습니다' })).toBeFocused();
  await expect(dialog).toContainText('다시 시도하면 AI에 다시 보내고 그만큼 예산을 씁니다.');
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('3단계');
  await dialog.getByRole('button', { name: '다시 시도' }).click();
  await expect(dialog.getByRole('heading', { name: 'AI가 단계를 나누고 있습니다' })).toBeFocused();
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(await calls(page, 'planner_resume_intake')).toEqual([{ id: session.id, expectedVersion: 3 }]);

  // This time the call fails: the manual draft, said to be one.
  await releasePlannerAi(page, 'fail');
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin')).toContainText('AI가 초안을 만들지 못해 기본 단계로 시작합니다.');
  await expect(dialog.getByRole('alert')).toHaveCount(0);

  // A used-up budget: the manual draft too, under the backend's words.
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await toWait(page, '중간 발표');
  await releasePlannerAi(page, 'budget');
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.getByRole('alert')).toHaveText('오늘이나 이번 달의 AI 예산을 다 써서 기본 단계 초안을 만들었습니다. 초안을 직접 고치거나 설정 › AI 도우미에서 예산을 늘려 주세요.');
  await expect(dialog.getByRole('textbox', { name: '2단계 이름' })).toHaveValue('중간 발표');
  await expect(dialog.locator('.plan-origin')).toContainText('AI가 초안을 만들지 못해 기본 단계로 시작합니다.');
});

test('closing while the AI works asks, stops the call and cancels', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { intakeAi: { hold: true } });
  await page.goto('/');
  await toWait(page, '기말 보고서');
  const dialog = flow(page);
  // Escape asks like 닫기; declining keeps the wait.
  await answerDialogs(page, 'cancel');
  await page.keyboard.press('Escape');
  await expect(dialog.getByRole('heading', { name: 'AI가 단계를 나누고 있습니다' })).toBeVisible();
  expect(await calls(page, 'planner_cancel_intake')).toEqual([]);

  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  const [answered] = await calls(page, 'planner_answer_intake');
  expect(await calls(page, 'planner_cancel_intake')).toEqual([{ id: answered.id, expectedVersion: 2 }]);
  expect(await plannerAiCalls(page)).toBe(0);
  expect((await plannerIntakeState(page)).sessions.map((item) => item.state)).toEqual(['cancelled']);
  expect((await plannerState(page)).tasks).toEqual([]);
});

test('consent is asked from 정보, and the questions can still turn to 직접 쓰기 before the AI starts', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, { model: 'deepseek-chat', keys: [DEEPSEEK] });
  await mockPlanner(page);
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  const asking = dialog.getByRole('region', { name: '동의하면 AI 도우미가 단계를 나눕니다' });
  await expect(asking).toContainText('보내는 내용에 아직 동의하지 않아 지금은 AI 없이 단계를 씁니다.');

  // Escape and 취소 in the consent dialog record nothing and leave 계획 세우기 open.
  const consent = page.getByRole('dialog', { name: 'AI에 보내는 내용' });
  await asking.getByRole('button', { name: '내용 보고 동의' }).click();
  await expect(consent).toBeVisible();
  await expect(consent).toContainText('api.deepseek.com');
  await page.keyboard.press('Escape');
  await expect(consent).toHaveCount(0);
  await expect(dialog).toBeVisible();
  await expect(asking.getByRole('button', { name: '내용 보고 동의' })).toBeFocused();
  expect(await calls(page, 'assistant_set_consent')).toEqual([]);

  await asking.getByRole('button', { name: '내용 보고 동의' }).click();
  await consent.getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의' }).click();
  await expect(consent).toHaveCount(0);
  await expect(dialog.getByRole('heading', { name: 'AI 도우미가 단계 초안을 만듭니다' })).toBeFocused();
  await expect(dialog.getByRole('status')).toHaveText('동의를 기록했습니다. 다음을 누르면 AI 도우미가 단계 초안을 만듭니다.');
  expect(await calls(page, 'assistant_set_consent')).toEqual([{ granted: true, host: 'api.deepseek.com' }]);

  await dialog.getByRole('textbox', { name: '제목', exact: true }).fill('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  expect((await plannerIntakeState(page)).sessions[0].manual).toBe(false);

  // 직접 쓰기 before the AI starts: nothing to stop, the questions stay and answer without AI.
  await dialog.locator('.plan-mode').getByRole('button', { name: '직접 쓰기로 바꾸기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-mode')).toHaveText(/직접\s*직접 쓰기로 바꿨습니다\. AI 없이 단계를 씁니다\./);
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(await calls(page, 'planner_manual_intake')).toEqual([{ id: session.id, expectedVersion: 1 }]);
  expect(session).toMatchObject({ manual: true, error: null });
  await expect(dialog.getByRole('region', { name: '참고할 노트' })).toHaveCount(0);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin')).toContainText('직접 쓰기로 바꿔 기본 단계로 시작합니다.');
  expect(await calls(page, 'planner_get_intake')).toEqual([]);
});

test('an AI 도우미 that cannot be used says why and opens its settings; off, it says nothing', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, { model: 'deepseek-chat' });
  await mockPlanner(page);
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  const blocked = dialog.getByRole('region', { name: 'AI 없이 단계를 씁니다' });
  await expect(blocked).toContainText('API 키를 저장해야 합니다.');

  // A session started now is manual, and says why.
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-mode')).toContainText('AI 없이 단계를 씁니다. API 키를 저장해야 합니다.');
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ manual: true, error: { code: 'llm_unavailable' } });
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);

  // From 정보 the line opens 설정 › AI 도우미, storing nothing.
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await blocked.getByRole('button', { name: '설정 › AI 도우미 열기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 2, name: 'AI 도우미', exact: true })).toBeVisible();
  expect((await plannerIntakeState(page)).sessions).toHaveLength(1);
});

test('with the AI 도우미 extension off 계획 세우기 says nothing of AI', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, { ...ready, enabled: false });
  await mockPlanner(page);
  await page.goto('/');
  await toDraft(page, '기말 보고서');
  await expect(flow(page).locator('.plan-mode, .plan-ai')).toHaveCount(0);
  expect(await calls(page, 'assistant_status')).toEqual([]);
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ manual: true, error: { code: 'llm_unavailable' } });
});

test('notes linked before the draft ground it, and the draft names the notes and steps it cites', async ({ page }) => {
  const guide = plannerNote({ id: id(0xa001), title: '과제 안내문', llm_allowed: true, body_md: '# 분량\nA4 5쪽 이내' });
  const own = plannerNote({ id: id(0xa002), title: '개인 메모', llm_allowed: false });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, {
    notes: [guide, own],
    intakeAi: {
      evidence: [
        { kind: 'fact', statement: '분량은 A4 5쪽 이내', note_id: guide.id, section_hash: '0123456789abcdef', section_index: 1, section_heading: '분량', step_keys: ['s2', 's4'], note_updated_at: '2026-11-24T01:30:00.000Z' },
        { kind: 'inference', statement: '자료 조사에 하루쯤 걸릴 것으로 보임', note_id: guide.id, section_hash: 'fedcba9876543210', section_index: 0, section_heading: null, step_keys: [], note_updated_at: '2026-11-20T12:00:00.000Z' },
        // A draft saved before the section's place was kept names its hash.
        { kind: 'inference', statement: '예전 초안의 근거', note_id: guide.id, section_hash: 'abcdef0123456789', section_index: null, section_heading: null, step_keys: [], note_updated_at: '2026-11-24T01:30:00.000Z' },
        // A note the call did not send is never cited.
        { kind: 'fact', statement: '보내지 않은 노트', note_id: own.id, section_hash: '1111222233334444', section_index: 0, section_heading: null, step_keys: ['s1'], note_updated_at: '2026-11-24T01:30:00.000Z' },
      ],
    },
  });
  await page.goto('/');
  await toQuestions(page, '기말 보고서');
  const dialog = flow(page);
  const ground = dialog.getByRole('region', { name: '참고할 노트' });
  await expect(ground).toContainText('‘AI에 보내기 허용’을 켠 노트만');
  await expect(ground).toContainText('아직 붙인 노트가 없습니다.');

  // The picker lists the notes, narrowed by a search; a linked one leaves it.
  await ground.getByRole('button', { name: '노트 붙이기' }).click();
  const search = ground.getByRole('searchbox', { name: '붙일 노트 찾기' });
  await expect(search).toBeFocused();
  const found = ground.getByRole('list', { name: '찾은 노트' });
  await expect(found.locator('.plan-ground-title')).toHaveText(['개인 메모', '과제 안내문']);
  await page.keyboard.insertText('안내');
  await expect(found.locator('.plan-ground-title')).toHaveText(['과제 안내문']);
  // Enter in the search sends no answers.
  await page.keyboard.press('Enter');
  expect(await calls(page, 'planner_answer_intake')).toEqual([]);
  await found.getByRole('button', { name: '‘과제 안내문’ 붙이기' }).click();
  const linked = ground.getByRole('list', { name: '붙인 노트' });
  await expect(linked.locator('li')).toHaveText([/과제 안내문\s*AI에 보냄/]);
  await expect(dialog.getByRole('status')).toHaveText('‘과제 안내문’ 노트를 붙였습니다.');
  await expect(search).toBeFocused();
  await search.fill('');
  await expect(found.locator('.plan-ground-title')).toHaveText(['개인 메모']);
  await found.getByRole('button', { name: '‘개인 메모’ 붙이기' }).click();
  await expect(linked.locator('li')).toHaveText([/개인 메모\s*AI에 보내지 않음/, /과제 안내문\s*AI에 보냄/]);
  await expect(ground).toContainText('AI에 보내지 않는 노트는 노트 화면에서 ‘AI에 보내기 허용’을 켜야 근거로 쓰입니다.');
  await expect(found.locator('li')).toHaveCount(0);
  await expect(ground).toContainText('붙일 노트가 없습니다.');

  // Escape closes the picker alone.
  await search.focus();
  await page.keyboard.press('Escape');
  await expect(search).toHaveCount(0);
  await expect(ground.getByRole('button', { name: '노트 붙이기' })).toBeFocused();
  await expect(dialog).toBeVisible();

  // A note changed elsewhere is read again before it is taken off.
  await changePlannerNote(page, own.id, { title: '개인 메모 (고침)' });
  await linked.getByRole('button', { name: '‘개인 메모’ 떼기' }).click();
  await expect(ground.getByRole('alert')).toHaveText('그사이 다른 곳에서 노트가 바뀌어 다시 불러왔습니다. 다시 시도해 주세요.');
  await linked.getByRole('button', { name: '‘개인 메모 (고침)’ 떼기' }).click();
  await expect(linked.locator('li')).toHaveText([/과제 안내문/]);
  const notes = await plannerNoteState(page);
  const goal = (await plannerIntakeState(page)).goals[0].id;
  expect(notes.map((note) => [note.title, note.links.map((link) => [link.target_kind, link.target_id])])).toEqual([
    ['과제 안내문', [['goal', goal]]], ['개인 메모 (고침)', []],
  ]);

  // The draft cites the note it was sent, by part and step.
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  const cites = dialog.getByRole('region', { name: '노트 근거' });
  const items = cites.getByRole('list', { name: '노트 근거 목록' }).getByRole('listitem');
  await expect(items).toHaveCount(3);
  await expect(items.nth(0)).toContainText('사실분량은 A4 5쪽 이내');
  // Which part of the note: its heading and paragraph as they were sent.
  await expect(items.nth(0)).toContainText('‘과제 안내문’ 노트 · ‘분량’ 부분, 2번째 문단 · 11월 24일 (화) 오전 10:30 기준');
  await expect(items.nth(0)).not.toContainText('그 뒤 노트가 바뀜');
  await expect(items.nth(0)).toContainText('관련 단계: 2단계 · 초안 쓰기, 4단계 · 제출 전 검토하기');
  await expect(items.nth(1)).toContainText('추론자료 조사에 하루쯤 걸릴 것으로 보임');
  await expect(items.nth(1)).toContainText('‘과제 안내문’ 노트 · 첫 문단 · 11월 20일 (금) 오후 9:00 기준 · 그 뒤 노트가 바뀜');
  await expect(items.nth(1)).toContainText('관련 단계 없음');
  await expect(items.nth(2)).toContainText('‘과제 안내문’ 노트 · 구간 #abcdef01 · 11월 24일 (화) 오전 10:30 기준');
  // The labels follow the steps as edited: one taken out renumbers the rest.
  await dialog.getByRole('button', { name: '3단계 빼기' }).click();
  await expect(items.nth(0)).toContainText('관련 단계: 2단계 · 초안 쓰기, 3단계 · 제출 전 검토하기');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '할 일 3개를 만들었습니다' })).toBeFocused();
  const [saved] = await calls(page, 'planner_update_draft');
  expect(saved.patch).not.toHaveProperty('evidence');
});

test('the wait and the AI’s notes fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { intakeAi: { hold: true }, notes: [plannerNote({ title: '아주 긴 제목의 노트 '.repeat(6).trim(), llm_allowed: true })] });
  await page.goto('/');
  await toQuestions(page, '기말 보고서');
  const dialog = flow(page);
  const fits = async () => {
    const box = await dialog.boundingBox();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(600);
    expect(await dialog.locator('.plan-body').evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  };
  const ground = dialog.getByRole('region', { name: '참고할 노트' });
  await ground.getByRole('button', { name: '노트 붙이기' }).click();
  await expect(ground.getByRole('list', { name: '찾은 노트' }).locator('li')).toHaveCount(1);
  await fits();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: 'AI가 단계를 나누고 있습니다' })).toBeFocused();
  await fits();
  await expect(dialog.getByRole('button', { name: '직접 쓰기로 바꾸기' })).toBeInViewport();
});

test('a title like a saved 틀 asks first: planned like it, turned down, or gone meanwhile', async ({ page }) => {
  const template = plannerTemplate({ name: '기말 보고서' });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { templates: [template] });
  await page.goto('/');
  await openTodos(page);
  const open = async (title: string) => {
    await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
    await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
    await page.keyboard.insertText(title);
    await flow(page).getByRole('button', { name: '다음', exact: true }).click();
    await expect(flow(page).getByRole('heading', { name: '전에 저장한 틀과 비슷합니다' })).toBeFocused();
  };
  const dialog = flow(page);
  await open('기말 보고서');
  // How alike and the 틀's steps, under 질문; nothing is drafted yet.
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('2질문');
  await expect(dialog.locator('.plan-lede')).toHaveText('‘기말 보고서’ 틀과 69% 비슷합니다. 이 틀처럼 단계를 나눌까요?');
  await expect(dialog.getByRole('list', { name: '‘기말 보고서’ 틀의 단계' }).locator('li')).toHaveText(['자료 조사 · 준비 · 30분', '초안 쓰기 · 작업 · 2시간', '다듬고 검토 · 검토 · 30분']);
  await expect(dialog).toContainText('이 틀로 나누면 이 단계로 초안을 시작합니다.');
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(session).toMatchObject({ state: 'type_detection', detected_type: { classification: 'similar', template_id: template.id }, template_id: null });

  // Planned like it: the questions still open come first, then the 틀's steps are the draft.
  await dialog.getByRole('button', { name: '이 틀로 나누기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  expect(await calls(page, 'planner_confirm_intake_type')).toEqual([{ id: session.id, confirmation: { similar: true, template_id: template.id }, expectedVersion: 1 }]);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin .plan-tag')).toHaveText('틀');
  await expect(dialog.locator('.plan-origin')).toContainText('‘기말 보고서’ 틀의 단계로 시작합니다. 이번 일에 맞게 고쳐 주세요.');
  await expect(dialog.getByRole('textbox', { name: '2단계 이름' })).toHaveValue('초안 쓰기');
  await expect(dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' })).toHaveValue('120');

  // Turned down: on to the questions of a new kind of work.
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await open('기말 보고서 초안');
  await dialog.getByRole('button', { name: '새로 나누기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const second = (await plannerIntakeState(page)).sessions[1];
  expect(second).toMatchObject({ state: 'clarification', detected_type: { classification: 'new', template_id: null }, template_id: null });
  expect((await calls(page, 'planner_confirm_intake_type'))[1]).toEqual({ id: second.id, confirmation: { similar: false }, expectedVersion: 1 });

  // A 틀 deleted after it was proposed cannot be chosen.
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await open('기말 보고서');
  await changePlannerTemplate(page, template.id, { deleted: true });
  await dialog.getByRole('button', { name: '이 틀로 나누기' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
  await expect(dialog.locator('.plan-lede')).toHaveText('비슷한 틀을 찾았지만 그사이 지워져 읽지 못했습니다. 새로 나눠 주세요.');
  await expect(dialog.getByRole('button', { name: '이 틀로 나누기' })).toBeDisabled();
  await dialog.getByRole('button', { name: '새로 나누기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
});

test('with the AI 도우미 a 틀 confirmed goes to the AI, whose draft names it; 직접 쓰기 turns the question down', async ({ page }) => {
  const template = plannerTemplate({ name: '기말 보고서' });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, ready);
  await mockPlanner(page, { templates: [template] });
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '전에 저장한 틀과 비슷합니다' })).toBeFocused();
  await expect(dialog).toContainText('이 틀로 나누면 AI 도우미가 이 틀을 참고해 초안을 만듭니다.');
  await expect(dialog.getByRole('region', { name: '참고할 노트' })).toBeVisible();
  await dialog.getByRole('button', { name: '이 틀로 나누기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin')).toContainText('AI 도우미가 만든 제안입니다 (‘기말 보고서’ 틀 참고).');
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);

  // 직접 쓰기 at the question: a new kind of work, asked without AI.
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '전에 저장한 틀과 비슷합니다' })).toBeFocused();
  await dialog.locator('.plan-mode').getByRole('button', { name: '직접 쓰기로 바꾸기' }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  expect((await plannerIntakeState(page)).sessions[1]).toMatchObject({ manual: true, state: 'clarification', detected_type: { classification: 'new' } });
});


// ---- 공지에서 요건 읽기 (PHASE4-PLAN §2.6, C22; DECISIONS D9, D44) ----
// A notice's own 계획 세우기 (its reader's header, a 기회 row) has the AI 도우미
// read the notice first while it is ready and the switch is on.

const deadlineOf = { document_id: 1, title: '한국어 공지 01', kind: 'deadline' as const };
// Rhythm's own prefill takes the nearest deadline still ahead: 신청 마감.
const noticeDates = [
  { ...deadlineOf, ordinal: 0, day: '2026-11-20', time: null, label: '1차 신청 마감' },
  { ...deadlineOf, ordinal: 1, day: '2026-11-28', time: '18:00', label: '신청 마감' },
  { ...deadlineOf, ordinal: 2, day: '2026-12-05', time: '24:00', label: '서류 마감' },
];
const outcomes = async (page: Page) => (await plannerNoticeReads(page)).map((read) => read.outcome);

async function openNotice(page: Page, id = 1) {
  await page.getByRole('button', { name: '받은 소식', exact: true }).click();
  await page.locator(`#notice-${id}`).click();
  await expect(page.locator('.reader-header h2')).toHaveText(`한국어 공지 0${id}`);
}

const planNotice = (page: Page) => page.getByRole('button', { name: '이 공지로 계획 세우기', exact: true }).click();
const readWait = (page: Page) => flow(page).getByRole('heading', { name: 'AI가 공지를 읽고 있습니다' });
const infoHeading = (page: Page) => flow(page).getByRole('heading', { name: '무엇을 계획할까요?' });
const filled = (page: Page) => flow(page).getByRole('region', { name: 'AI가 공지를 읽고 칸을 채웠습니다' });
const readTag = (page: Page, label: string) => flow(page).locator('.plan-field', { hasText: label }).locator('.plan-read-tag');

test('a public notice’s own 계획 세우기 waits for the AI 도우미’s reading, then marks the fields it filled', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, noticeDates });
  await mockAssistant(page, ready);
  await mockPlanner(page, { noticeReads: [{ hold: true, summary: '교내 SW 공모전 참가 신청 안내입니다.', requirements: ['재학생만 참가', '팀은 3명 이하'],
    deliverables: ['참가 신청서', '작품 설명서'], notes: ['문의는 학과 사무실'], deadline: 2 }] });
  await page.goto('/');
  await openNotice(page);
  await planNotice(page);
  const dialog = flow(page);

  // The read waits under 정보, saying what goes where; nothing is stored.
  await expect(readWait(page)).toBeFocused();
  await expect(dialog.locator('.plan-lede')).toContainText('공지의 제목과 본문(가린 뒤), Rhythm이 공지에서 찾은 날짜를 api.deepseek.com에 보내 요건, 제출물과 마감을 읽습니다.');
  await expect(dialog.getByRole('timer')).toHaveText(/^\d+초 지났습니다$/);
  await expect(dialog.locator('[aria-current="step"]')).toHaveText('1정보');
  const [sent] = await calls(page, 'planner_read_notice');
  expect(sent.documentId).toBe(1);
  expect(sent.requestId).toMatch(/^[0-9a-f-]{36}$/);
  expect(await plannerNoticeReads(page)).toEqual([{ documentId: 1, requestId: sent.requestId, outcome: 'pending' }]);

  await releasePlannerNotice(page);
  await expect(infoHeading(page)).toBeFocused();
  await expect(filled(page)).toContainText('교내 SW 공모전 참가 신청 안내입니다.');
  // The AI chose 서류 마감 (a whole day) among Rhythm's dates, and the screen says it may be wrong.
  await expect(filled(page).locator('.plan-read-due')).toHaveText('마감은 AI가 공지에서 찾은 날짜 가운데 고른 것(‘서류 마감’)이라 틀릴 수 있으니 원문에서 확인하세요.');
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('한국어 공지 01');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-12-05');
  await expect(dialog.getByRole('combobox', { name: '시', exact: true })).toHaveValue('');
  const deliverable = dialog.getByRole('textbox', { name: /^결과물 \(선택\)/ });
  const description = dialog.getByRole('textbox', { name: /^설명 \(선택\)/ });
  await expect(deliverable).toHaveValue('- 참가 신청서\n- 작품 설명서');
  await expect(description).toHaveValue('교내 SW 공모전 참가 신청 안내입니다.\n\n- 재학생만 참가\n- 팀은 3명 이하');
  // Each field it filled says so, in its name too; the title is the notice's own.
  for (const label of ['마감 날짜', '결과물', '설명']) await expect(readTag(page, label)).toHaveText('AI가 공지에서 읽음');
  await expect(dialog.getByLabel('마감 날짜 (선택) AI가 공지에서 읽음')).toBeVisible();
  await expect(readTag(page, '제목')).toHaveCount(0);

  // The lists it read stay folded until asked for.
  const lists = filled(page).locator('details');
  await expect(lists.locator('summary')).toHaveText('읽은 내용 · 요건 2개 · 제출물 2개 · 참고 1개');
  await expect(filled(page).getByRole('list', { name: '공지에서 읽은 요건' })).toBeHidden();
  await lists.locator('summary').click();
  await expect(filled(page).getByRole('list', { name: '공지에서 읽은 요건' }).getByRole('listitem')).toHaveText(['재학생만 참가', '팀은 3명 이하']);
  await expect(filled(page).getByRole('list', { name: '공지에서 읽은 제출물' }).getByRole('listitem')).toHaveText(['참가 신청서', '작품 설명서']);
  await expect(filled(page).getByRole('list', { name: '공지에서 읽은 참고' }).getByRole('listitem')).toHaveText(['문의는 학과 사무실']);

  // A field the person changes is theirs: its mark goes. Nothing was stored by the read.
  await deliverable.fill('참가 신청서 한 부');
  await expect(readTag(page, '결과물')).toHaveCount(0);
  await expect(readTag(page, '설명')).toHaveCount(1);
  expect(await plannerIntakeState(page)).toEqual({ goals: [], sessions: [] });

  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(session).toMatchObject({ origin: { kind: 'notice', reference: ['computing-updates', '551681'] }, input: {
    title: '한국어 공지 01', due_at: null, due_date: '2026-12-05', deliverable: '참가 신청서 한 부',
    description: '교내 SW 공모전 참가 신청 안내입니다.\n\n- 재학생만 참가\n- 팀은 3명 이하',
  } });
  expect(await outcomes(page)).toEqual(['answered']);
});

test('직접 쓰기로 바꾸기 stops the read and keeps Rhythm’s prefill; a read without a deadline empties it; 닫기 and Escape stop a read', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, noticeDates });
  await mockAssistant(page, ready);
  await mockPlanner(page, { noticeReads: [{ hold: true, deadline: 1 }, { summary: '설명회 안내입니다.' }, { hold: true }, { hold: true }] });
  await page.goto('/');
  await openNotice(page);
  await planNotice(page);
  const dialog = flow(page);
  await expect(readWait(page)).toBeFocused();
  await dialog.getByRole('button', { name: '직접 쓰기로 바꾸기' }).click();
  await expect(infoHeading(page)).toBeFocused();
  await expect.poll(() => outcomes(page)).toEqual(['cancelled']);
  const [first] = await calls(page, 'planner_read_notice');
  expect(await calls(page, 'planner_cancel_parse')).toEqual([{ requestId: first.requestId }]);
  // Rhythm's own prefill: the nearest deadline still ahead, nothing marked as read.
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await expect(dialog.getByRole('combobox', { name: '시', exact: true })).toHaveValue('6');
  await expect(dialog.locator('.plan-read-tag')).toHaveCount(0);
  await expect(dialog.getByRole('textbox', { name: /^설명/ })).toHaveCount(0);
  const switched = dialog.getByRole('region', { name: '직접 쓰기로 바꿨습니다' });
  await expect(switched).toContainText('제목과 마감은 Rhythm이 공지에서 찾은 대로 채웠습니다.');

  // Read on request: no submission deadline among the dates this time, so the due empties.
  await switched.getByRole('button', { name: 'AI로 공지 읽기' }).click();
  await expect(filled(page).locator('.plan-read-due')).toHaveText('AI가 공지에서 찾은 날짜 가운데 제출 마감을 고르지 않아 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.');
  await expect(infoHeading(page)).toBeFocused();
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('');
  await expect(readTag(page, '마감 날짜')).toHaveCount(0);
  await expect(dialog.getByRole('textbox', { name: /^설명/ })).toHaveValue('설명회 안내입니다.');
  await expect(filled(page).locator('details')).toHaveCount(0);
  // Before 다음 nothing is asked and nothing is left.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(flow(page)).toHaveCount(0);

  // 닫기 while it reads stops the read; so does Escape, which leaves the reader open.
  await planNotice(page);
  await expect(readWait(page)).toBeFocused();
  await flow(page).getByRole('button', { name: '닫기', exact: true }).click();
  await expect(flow(page)).toHaveCount(0);
  await planNotice(page);
  await expect(readWait(page)).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(flow(page)).toHaveCount(0);
  await expect(page.locator('.reader-header h2')).toHaveText('한국어 공지 01');
  await expect.poll(() => outcomes(page)).toEqual(['cancelled', 'answered', 'cancelled', 'cancelled']);
  expect((await calls(page, 'planner_cancel_parse')).length).toBe(3);
  expect(await dialogMessages(page)).toEqual([]);
  expect(await plannerIntakeState(page)).toEqual({ goals: [], sessions: [] });
});

test('a failed read, a past or unknown date and a used-up budget keep Rhythm’s due or empty it, and say why', async ({ page }) => {
  const failed: PlannerError = { code: 'llm_unavailable', message: 'AI가 공지를 읽지 못했습니다. 다시 시도하거나 계획 내용을 직접 채워 주세요.', issues: [] };
  const budget: PlannerError = { code: 'budget_exceeded', message: '오늘이나 이번 달의 AI 예산을 다 썼습니다. 설정 › AI 도우미에서 예산을 늘리거나 계획 내용을 직접 채워 주세요.', issues: [] };
  await mockDesktop(page, { extensions: { planner: true }, noticeDates });
  await mockAssistant(page, ready);
  await mockPlanner(page, { noticeReads: [{ error: failed }, { deadline: 0 }, { deadline: 'refused' }, { error: budget }] });
  await page.goto('/');
  await openNotice(page);
  const dialog = flow(page);

  // A call that failed keeps Rhythm's prefill and may go again.
  await planNotice(page);
  const unread = dialog.getByRole('region', { name: '공지를 AI로 읽지 못했습니다' });
  await expect(unread).toContainText(failed.message);
  await expect(infoHeading(page)).toBeFocused();
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  // A date already over is not a due.
  await unread.getByRole('button', { name: 'AI로 공지 읽기' }).click();
  await expect(filled(page).locator('.plan-read-due')).toHaveText('AI가 고른 마감(‘1차 신청 마감’)이 이미 지나 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // Neither is a date the notice does not have.
  await planNotice(page);
  await expect(filled(page).locator('.plan-read-due')).toHaveText('AI가 공지에 없는 날짜를 마감으로 골라 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // A used-up budget says so and offers no read again.
  await planNotice(page);
  await expect(dialog.getByRole('region', { name: '공지를 AI로 읽지 못했습니다' })).toContainText(budget.message);
  await expect(dialog.getByRole('button', { name: 'AI로 공지 읽기' })).toHaveCount(0);
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  expect(await outcomes(page)).toEqual(['failed', 'answered', 'answered', 'failed']);
});

test('a Cybercampus course notice and a date row go without AI; with the switch off or no consent nothing is sent until asked', async ({ page }) => {
  const dates = noticeDates.map((date) => ({ ...date, document_id: 2, title: '한국어 공지 02' }));
  await mockDesktop(page, { extensions: { planner: true }, noticeDates: dates, noticeSources: ['cybercampus', 'computing-updates'],
    sourceList: [board, { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true }] });
  await mockAssistant(page, ready);
  await mockPlanner(page, { noticeReads: [{ summary: '동의한 뒤 읽은 공지입니다.', deadline: 1 }] });
  await page.goto('/');
  const dialog = flow(page);

  // A course notice is private: never sent, and 정보 says why.
  await openNotice(page, 1);
  await planNotice(page);
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await expect(dialog.getByRole('region', { name: '강의 공지는 AI에 보내지 않습니다' })).toContainText('사이버캠퍼스 강의 공지는 개인 자료라 AI 도우미로 읽지 않고');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // A date row keeps the date it names.
  await openNotice(page, 2);
  await page.getByRole('region', { name: /공지 속 날짜/ }).getByRole('button', { name: '서류 마감 계획 세우기', exact: true }).click();
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('서류 마감 · 한국어 공지 02');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-12-05');
  await expect(dialog.locator('.plan-read')).toHaveCount(0);
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // The switch off: Rhythm's prefill and not a word of it.
  await changeAssistant(page, { noticeRequirements: false });
  await planNotice(page);
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await expect(dialog.locator('.plan-read')).toHaveCount(0);
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  expect(await calls(page, 'planner_read_notice')).toEqual([]);

  // Without consent nothing is read; consent given here offers the read, which waits for its own press.
  await changeAssistant(page, { noticeRequirements: true, consent: null });
  await planNotice(page);
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await expect(dialog.locator('.plan-read')).toHaveCount(0);
  await dialog.getByRole('button', { name: '내용 보고 동의' }).click();
  const consent = page.getByRole('dialog', { name: 'AI에 보내는 내용' });
  await expect(consent.getByRole('list', { name: '보내는 것', exact: true })).toContainText('공지로 계획 세우기를 누른 공개 공지의 제목과 본문(가린 뒤, 16KB까지)');
  await expect(consent.getByRole('list', { name: '보내지 않는 것', exact: true })).toContainText('사이버캠퍼스 강의 공지');
  await consent.getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의' }).click();
  const offer = dialog.getByRole('region', { name: 'AI 도우미로 공지를 읽을 수 있습니다' });
  await expect(offer).toContainText('api.deepseek.com에 보내 요건, 제출물과 마감을 채웁니다.');
  expect(await calls(page, 'planner_read_notice')).toEqual([]);
  await offer.getByRole('button', { name: 'AI로 공지 읽기' }).click();
  await expect(filled(page)).toContainText('동의한 뒤 읽은 공지입니다.');
  await expect(readTag(page, '마감 날짜')).toHaveCount(1);
  expect((await calls(page, 'planner_read_notice')).map((args) => args.documentId)).toEqual([2]);
});

test('기회 rows offer 계획 세우기 due at their open deadline, read like the notice’s own', async ({ page }) => {
  await mockDesktop(page, { count: 3, extensions: { planner: true }, aiEmbeddingInstalled: true,
    aiCategoryOf: { 1: '공모전·대회', 2: '인턴·채용', 3: '교육·프로그램' },
    noticeDates: [
      { document_id: 1, ordinal: 0, title: '한국어 공지 01', day: '2026-11-28', time: '18:00', label: '신청 마감', kind: 'deadline' },
      { document_id: 2, ordinal: 0, title: '한국어 공지 02', day: '2026-11-20', time: null, label: '신청 마감', kind: 'deadline' },
    ] });
  await mockAssistant(page, { ...ready, noticeRequirements: false });
  await mockPlanner(page, { noticeReads: [{ summary: '공모전 안내입니다.', deadline: 0 }] });
  await page.goto('/');
  await page.getByRole('button', { name: '기회', exact: true }).click();
  const rows = page.locator('.notice-list > li');
  await expect(rows.locator('.notice-title')).toHaveText([/한국어 공지 01/, /한국어 공지 03/]);
  const dialog = flow(page);

  // Due at the deadline the row shows (Korean time); a row without one has no due.
  await page.getByRole('button', { name: '한국어 공지 01 계획 세우기', exact: true }).click();
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('한국어 공지 01');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await expect(dialog.getByRole('combobox', { name: '시', exact: true })).toHaveValue('6');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(page.getByRole('button', { name: '한국어 공지 01 계획 세우기', exact: true })).toBeFocused();
  await page.getByRole('button', { name: '한국어 공지 03 계획 세우기', exact: true }).click();
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // A closed one offers nothing, and neither does a row while choosing.
  await page.getByLabel('마감 지난 공지도 보기').check();
  await expect(rows).toHaveCount(3);
  await expect(page.getByRole('button', { name: '한국어 공지 02 계획 세우기', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '선택', exact: true }).click();
  await expect(page.getByRole('button', { name: /계획 세우기$/ })).toHaveCount(0);
  await page.getByRole('button', { name: '선택 끝내기', exact: true }).click();
  expect(await calls(page, 'planner_read_notice')).toEqual([]);

  // With the switch on the row's notice is read first, like its header's.
  await changeAssistant(page, { noticeRequirements: true });
  await page.getByRole('button', { name: '한국어 공지 01 계획 세우기', exact: true }).click();
  await expect(filled(page).locator('.plan-read-due')).toHaveText('마감은 AI가 공지에서 찾은 날짜 가운데 고른 것(‘신청 마감’)이라 틀릴 수 있으니 원문에서 확인하세요.');
  await expect(readTag(page, '마감 날짜')).toHaveCount(1);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ origin: { kind: 'notice', reference: ['computing-updates', '551681'] },
    input: { title: '한국어 공지 01', due_at: '2026-11-28T09:00:00.000Z', description: '공모전 안내입니다.' } });
});

test('the notice read fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await mockDesktop(page, { extensions: { planner: true }, noticeDates });
  await mockAssistant(page, ready);
  await mockPlanner(page, { noticeReads: [{ hold: true, summary: '아주 긴 요약입니다. '.repeat(12), requirements: Array.from({ length: 8 }, (_, index) => `요건 ${index + 1}: ${'긴 설명 '.repeat(10)}`),
    deliverables: ['참가 신청서'], deadline: 1, excerpt_only: true, truncated: true }] });
  await page.goto('/');
  await openNotice(page);
  await planNotice(page);
  await expect(readWait(page)).toBeFocused();
  const body = flow(page).locator('.plan-body');
  const fits = async () => {
    const box = await flow(page).boundingBox();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(600);
    expect(await body.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  };
  await fits();
  await expect(flow(page).getByRole('button', { name: '직접 쓰기로 바꾸기' })).toBeInViewport();
  await releasePlannerNotice(page);
  await expect(infoHeading(page)).toBeFocused();
  await expect(filled(page)).toContainText('공지를 아직 열지 않아 공지 피드의 앞부분만 읽었습니다. 날짜는 공지 전체에서 찾은 것입니다.');
  await expect(filled(page)).toContainText('공지가 길어 앞부분만 읽었습니다.');
  await filled(page).locator('summary').click();
  await expect(filled(page).getByRole('list', { name: '공지에서 읽은 요건' }).getByRole('listitem')).toHaveCount(8);
  await fits();
  await flow(page).getByRole('textbox', { name: /^설명/ }).scrollIntoViewIfNeeded();
  await expect(readTag(page, '설명')).toBeInViewport();
});
