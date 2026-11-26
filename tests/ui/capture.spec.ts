import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import { failPlannerNext, mockPlanner, plannerCaptureState, plannerCommitmentDraft, plannerCommitments, plannerState, plannerTaskDraft, type PlannerCaptureAnswer } from './planner-fixture';
import { assistantState, changeAssistant, mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';

// 말로 적기 (PlannerCapture.svelte; PHASE3-PLAN §2.4 and C17, SERVER-SPEC
// §3.17, DECISIONS D31): a note read by the AI 도우미 into task drafts on the
// 할 일 page and into appointment drafts in the calendar's day panel; only the
// drafts picked are added, with the ordinary create commands. Only the IPC
// boundary is mocked (planner-fixture.ts, assistant-fixture.ts): nothing here
// reaches a provider. It is Tuesday 2026-11-24, 10:00 in Seoul, the owner's
// zone; the clock reads in 12-hour time.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

// The AI 도우미 ready: a model, a key for DeepSeek's origin and consent for its host.
const READY: AssistantFixtureOptions = { model: 'deepseek-chat', keys: ['https://api.deepseek.com'], consent: { granted: true, host: 'api.deepseek.com' } };
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(`${date}T${time}:00+09:00`).toISOString();
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const BUDGET = '오늘이나 이번 달의 AI 예산을 다 썼습니다. 설정 › AI 도우미에서 예산을 늘리거나 할 일을 직접 적어 주세요.';

const panel = (page: Page) => page.getByRole('region', { name: '말로 적기', exact: true });
const draft = (page: Page, title: string) => panel(page).locator('.capture-draft').filter({ has: page.locator('.capture-draft-title', { hasText: title }) });
const status = (page: Page) => panel(page).locator('.capture-status');

async function setup(page: Page, planner: Parameters<typeof mockPlanner>[1] = {}, assistant: AssistantFixtureOptions = READY) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, planner);
  await mockAssistant(page, assistant);
  await page.goto('/');
}

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

async function openCapture(page: Page) {
  await page.getByRole('button', { name: '말로 적기', exact: true }).click();
  await expect(panel(page)).toBeVisible();
}

const TASK_NOTE = '금요일까지 보고서 초안, 내일 8시까지 교수님께 메일, 장보기, 다음 학기 생각해 보기';
const taskDrafts: PlannerCaptureAnswer = {
  drafts: [
    plannerTaskDraft({ title: '보고서 초안', due_date: '2026-11-27', notes: ['date_assumed'] }),
    plannerTaskDraft({ title: '교수님께 메일', due_at: at('08:00', '2026-11-25'), notes: ['meridiem_assumed'] }),
    plannerTaskDraft({ title: '장보기' }),
  ],
  leftover: '다음 학기 생각해 보기',
};

test('a note becomes task drafts with what the AI assumed, and only the picked ones are added, a date alone all day', async ({ page }) => {
  await setup(page, { captures: [taskDrafts] });
  await openTodos(page);
  await openCapture(page);
  await expect(page.getByRole('button', { name: '말로 적기', exact: true })).toHaveAttribute('aria-expanded', 'true');
  const note = panel(page).getByRole('textbox', { name: '할 일 메모', exact: true });
  await expect(note).toBeFocused();
  // The panel says where the note goes before anything is sent.
  await expect(panel(page)).toContainText('받는 곳 api.deepseek.com에 보냅니다');
  await page.keyboard.insertText(TASK_NOTE);
  await expect(panel(page).locator('.capture-count')).toHaveText(`${[...TASK_NOTE].length}/500`);
  await page.keyboard.press('Enter');

  const result = panel(page).getByRole('heading', { name: '읽은 할 일', exact: true });
  await expect(result).toBeFocused();
  await expect(status(page)).toHaveText('할 일 3개를 읽었습니다. 추가할 초안을 고른 뒤 추가해 주세요.');
  // The note alone is sent, with a fresh request id; the backend picks the owner's zone.
  const [read] = await calls(page, 'planner_parse_tasks');
  expect(read).toEqual({ capture: { text: TASK_NOTE }, requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) });
  expect(await plannerCaptureState(page)).toEqual([{ command: 'planner_parse_tasks', text: TASK_NOTE, requestId: read.requestId, outcome: 'answered' }]);
  // Nothing is written by reading.
  expect(await calls(page, 'planner_create_task')).toEqual([]);

  await expect(panel(page).locator('.capture-draft-title')).toHaveText(['보고서 초안', '교수님께 메일', '장보기']);
  await expect(draft(page, '보고서 초안').locator('.capture-when')).toHaveText('마감 11월 27일 (금)');
  await expect(draft(page, '보고서 초안').locator('.capture-note')).toHaveText(['날짜는 가장 가까운 날로 짐작함']);
  await expect(draft(page, '교수님께 메일').locator('.capture-when')).toHaveText('마감 11월 25일 (수) 오전 8:00');
  await expect(draft(page, '교수님께 메일').locator('.capture-note')).toContainText('오전으로 읽음');
  await expect(draft(page, '장보기').locator('.capture-when')).toHaveText('마감 없음');
  await expect(draft(page, '장보기').locator('.capture-note')).toHaveCount(0);
  await expect(panel(page).locator('.capture-leftover')).toContainText('읽지 못한 부분');
  await expect(panel(page).locator('.capture-leftover-text')).toHaveText('다음 학기 생각해 보기');
  for (const title of ['보고서 초안', '교수님께 메일', '장보기']) await expect(panel(page).getByRole('checkbox', { name: title, exact: true })).toBeChecked();

  // 장보기 is left out; the guessed 오전 becomes 오후 on the wall clock.
  await panel(page).getByRole('checkbox', { name: '장보기', exact: true }).uncheck();
  await panel(page).getByRole('button', { name: '교수님께 메일 시각을 오후로 바꾸기', exact: true }).click();
  await expect(draft(page, '교수님께 메일').locator('.capture-when')).toHaveText('마감 11월 25일 (수) 오후 8:00');
  await expect(draft(page, '교수님께 메일').locator('.capture-note')).toContainText('오후로 바꿈');
  await expect(status(page)).toHaveText('‘교수님께 메일’ 시각을 오후로 바꿨습니다: 마감 11월 25일 (수) 오후 8:00');

  // The first add fails: its row keeps the reason and stays picked, the other is added.
  await failPlannerNext(page, 'planner_create_task', { code: 'internal_error', message: '로컬 저장소에 접근할 수 없습니다.', issues: [] });
  await panel(page).getByRole('button', { name: '할 일 2개 추가', exact: true }).click();
  await expect(status(page)).toHaveText('‘교수님께 메일’ 할 일을 추가했습니다.');
  await expect(draft(page, '보고서 초안').getByRole('alert')).toHaveText('로컬 저장소에 접근할 수 없습니다.');
  await expect(draft(page, '교수님께 메일')).toContainText('추가함');
  await expect(panel(page).getByRole('checkbox', { name: '교수님께 메일' })).toHaveCount(0);
  await panel(page).getByRole('button', { name: '할 일 1개 추가', exact: true }).click();
  await expect(status(page)).toHaveText('‘보고서 초안’ 할 일을 추가했습니다.');
  await expect(draft(page, '보고서 초안').getByRole('alert')).toHaveCount(0);

  // DECISIONS D31: the date alone is an all-day due; the switched time is sent as switched.
  expect(await calls(page, 'planner_create_task')).toEqual([
    { task: { title: '보고서 초안', due_date: '2026-11-27' } },
    { task: { title: '교수님께 메일', due_at: at('20:00', '2026-11-25') } },
    { task: { title: '보고서 초안', due_date: '2026-11-27' } },
  ]);
  const tasks = (await plannerState(page)).tasks;
  expect(tasks.map(({ title, due_all_day, due_date }) => ({ title, due_all_day, due_date }))).toEqual([
    { title: '교수님께 메일', due_all_day: false, due_date: null },
    { title: '보고서 초안', due_all_day: true, due_date: '2026-11-27' },
  ]);
  await expect(page.getByRole('list', { name: '내일', exact: true })).toContainText('교수님께 메일');
  await expect(page.getByRole('list', { name: '7일 안', exact: true })).toContainText('보고서 초안');
  // 장보기 waits to be picked, so the note stays.
  await expect(panel(page).getByRole('checkbox', { name: '장보기', exact: true })).not.toBeChecked();
  await expect(panel(page).locator('.capture-foot')).toContainText('추가할 초안을 골라 주세요.');
  await expect(panel(page).getByRole('textbox', { name: '할 일 메모', exact: true })).toHaveValue(TASK_NOTE);

  await panel(page).getByRole('button', { name: '닫기', exact: true }).click();
  await expect(panel(page)).toHaveCount(0);
  await expect(page.getByRole('button', { name: '말로 적기', exact: true })).toBeFocused();
});

test('고치기 opens the add form with the draft; cancelling keeps the draft and saving adds it as edited', async ({ page }) => {
  await setup(page, { captures: [{ drafts: [plannerTaskDraft({ title: '발표 자료', due_at: at('14:00', '2026-11-26') })], leftover: '' }] });
  await openTodos(page);
  await openCapture(page);
  await page.keyboard.insertText('목요일 오후 2시까지 발표 자료');
  await panel(page).getByRole('button', { name: '읽기', exact: true }).click();
  const fix = panel(page).getByRole('button', { name: '발표 자료 고치기', exact: true });
  await fix.click();

  const title = page.locator('#planner-task-title-new');
  await expect(title).toBeFocused();
  await expect(title).toHaveValue('발표 자료');
  await expect(page.getByLabel('마감 날짜 (선택)', { exact: true })).toHaveValue('2026-11-26');
  await expect(page.locator('.task-form').getByRole('group', { name: '시간 (선택)', exact: true }).getByRole('combobox', { name: '시', exact: true })).toHaveValue('2');
  // The panel waits while the form holds the draft.
  await expect(panel(page).getByRole('checkbox', { name: '발표 자료', exact: true })).toBeDisabled();
  await expect(fix).toBeDisabled();

  await page.keyboard.press('Escape');
  await expect(page.locator('.task-form')).toHaveCount(0);
  await expect(fix).toBeFocused();
  await expect(panel(page).getByRole('checkbox', { name: '발표 자료', exact: true })).toBeChecked();
  expect(await calls(page, 'planner_create_task')).toEqual([]);

  await fix.click();
  await expect(title).toBeFocused();
  await title.fill('발표 자료 만들기');
  await page.locator('.task-form').getByRole('button', { name: '추가', exact: true }).click();
  await expect(page.locator('.task-form')).toHaveCount(0);
  await expect(panel(page).getByRole('heading', { name: '읽은 할 일', exact: true })).toBeFocused();
  await expect(draft(page, '발표 자료')).toContainText('추가함');
  await expect(page.locator('.planner-tasks > .tasks-toolbar .archive-feedback')).toHaveText('할 일을 추가했습니다.');
  // Every draft is in: the note is done with, and nothing is left to add.
  await expect(panel(page).getByRole('textbox', { name: '할 일 메모', exact: true })).toHaveValue('');
  await expect(panel(page).locator('.capture-foot')).toHaveCount(0);
  expect(await calls(page, 'planner_create_task')).toEqual([{ task: { title: '발표 자료 만들기', due_at: at('14:00', '2026-11-26') } }]);
});

test('취소, closing the panel and leaving the page stop a read; its answer is dropped and the note stays', async ({ page }) => {
  const one = (title: string): PlannerCaptureAnswer => ({ drafts: [plannerTaskDraft({ title })], leftover: '' });
  await setup(page, { captures: [{ ...one('먼저 읽은 것'), hold: true }, one('장보기'), { ...one('떠나며'), hold: true }, { ...one('닫으며'), hold: true }] });
  await openTodos(page);
  await openCapture(page);
  const note = panel(page).getByRole('textbox', { name: '할 일 메모', exact: true });
  await page.keyboard.insertText('장보기');
  await panel(page).getByRole('button', { name: '읽기', exact: true }).click();
  await expect(panel(page).locator('.capture-wait')).toContainText('AI가 메모를 읽고 있습니다.');
  const cancel = panel(page).getByRole('button', { name: '취소', exact: true });
  await expect(cancel).toBeFocused();
  await expect(note).toHaveAttribute('readonly', '');

  await cancel.click();
  await expect(status(page)).toHaveText('읽기를 취소했습니다. 메모는 그대로 있습니다.');
  await expect(note).toBeFocused();
  await expect(note).toHaveValue('장보기');
  const [first] = await plannerCaptureState(page);
  expect(await calls(page, 'planner_cancel_parse')).toEqual([{ requestId: first.requestId }]);
  await expect.poll(async () => (await plannerCaptureState(page))[0].outcome).toBe('cancelled');
  // The stopped read's refusal is not shown, and it made no drafts.
  await expect(panel(page).getByRole('alert')).toHaveCount(0);
  await expect(panel(page).getByRole('heading', { name: '읽은 할 일' })).toHaveCount(0);

  // A new read gets its own id and its answer.
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-draft-title')).toHaveText(['장보기']);
  const reads = await plannerCaptureState(page);
  expect(reads[1].requestId).not.toBe(first.requestId);

  // Leaving the page stops the read in flight.
  await note.focus();
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-wait')).toBeVisible();
  await navigate(page, '오늘');
  await expect.poll(async () => (await calls(page, 'planner_cancel_parse')).length).toBe(2);
  await expect.poll(async () => (await plannerCaptureState(page))[2].outcome).toBe('cancelled');

  // So does closing the panel.
  await openTodos(page);
  await openCapture(page);
  await page.keyboard.insertText('닫으며');
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-wait')).toBeVisible();
  await panel(page).getByRole('button', { name: '닫기', exact: true }).click();
  await expect(panel(page)).toHaveCount(0);
  await expect(page.getByRole('button', { name: '말로 적기', exact: true })).toBeFocused();
  await expect.poll(async () => (await plannerCaptureState(page))[3]?.outcome).toBe('cancelled');
  const all = await plannerCaptureState(page);
  expect((await calls(page, 'planner_cancel_parse')).map((call: any) => call.requestId)).toEqual([all[0].requestId, all[2].requestId, all[3].requestId]);
  expect(await calls(page, 'planner_create_task')).toEqual([]);
});

test('without the AI 도우미 turned on, neither the 할 일 page nor the calendar offers 말로 적기', async ({ page }) => {
  await setup(page, {}, { ...READY, enabled: false });
  await openTodos(page);
  await expect(page.getByRole('button', { name: '계획 세우기', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: '말로 적기', exact: true })).toHaveCount(0);
  await navigate(page, '캘린더');
  await expect(page.locator('#calendar-commitment-add')).toBeVisible();
  await expect(page.getByRole('button', { name: '말로 적기', exact: true })).toHaveCount(0);
  expect(await calls(page, 'assistant_status')).toEqual([]);
});

test('without a key the panel says what is missing and opens 설정 › AI 도우미', async ({ page }) => {
  await setup(page, {}, { model: 'deepseek-chat' });
  await openTodos(page);
  await openCapture(page);
  const guide = panel(page).locator('.capture-guide');
  await expect(guide).toBeFocused();
  await expect(guide).toContainText('AI 도우미를 아직 쓸 수 없습니다. API 키를 저장해야 합니다.');
  await expect(guide).toContainText('그동안은 할 일 추가로 직접 적을 수 있습니다.');
  await expect(panel(page).getByRole('textbox')).toHaveCount(0);
  await panel(page).getByRole('button', { name: 'AI 도우미 설정 열기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '연결', exact: true })).toBeVisible();
  expect(await calls(page, 'planner_parse_tasks')).toEqual([]);
});

test('consent is asked in place; once it is revoked elsewhere a read sends nothing and the panel asks again', async ({ page }) => {
  await setup(page, { captures: [{ drafts: [plannerTaskDraft({ title: '장보기' })], leftover: '' }] }, { model: 'deepseek-chat', keys: ['https://api.deepseek.com'] });
  await openTodos(page);
  await openCapture(page);
  await expect(panel(page).locator('.capture-guide')).toContainText('AI 도우미를 아직 쓸 수 없습니다. 보내는 내용에 동의해야 합니다.');
  await panel(page).getByRole('button', { name: '보내는 내용 보고 동의하기', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'AI에 보내는 내용', exact: true });
  await expect(dialog).toContainText('말로 적기에 적은 글과 오늘 날짜, 요일, 시각, 시간대');
  await dialog.getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  const note = panel(page).getByRole('textbox', { name: '할 일 메모', exact: true });
  await expect(note).toBeFocused();
  expect((await assistantState(page)).consent).toMatchObject({ granted: true, host: 'api.deepseek.com' });

  // Consent taken back in another window: the read is refused before anything is sent.
  await changeAssistant(page, { consent: { granted: false, host: 'api.deepseek.com', at: '2026-11-24T01:00:00.000Z' } });
  await page.keyboard.insertText('장보기');
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-guide')).toContainText('보내는 내용에 동의해야 합니다.');
  await expect(panel(page).locator('.capture-guide')).toBeFocused();
  await expect(panel(page).getByRole('alert')).toHaveCount(0);
  expect(await calls(page, 'planner_parse_tasks')).toHaveLength(1);
  expect(await plannerCaptureState(page)).toEqual([]);
});

test('a used-up budget, a failed read and a note with nothing to add each say so and keep the note', async ({ page }) => {
  await setup(page, { captures: [
    { error: { code: 'budget_exceeded', message: BUDGET, issues: [] } },
    { error: { code: 'llm_unavailable', message: 'AI가 제시간에 답하지 않았습니다. 다시 시도하거나 할 일을 직접 적어 주세요.', issues: [] } },
    { drafts: [], leftover: '그냥 기분이 좋다' },
  ] });
  await openTodos(page);
  await openCapture(page);
  const note = panel(page).getByRole('textbox', { name: '할 일 메모', exact: true });
  await page.keyboard.insertText('그냥 기분이 좋다');
  await page.keyboard.press('Enter');
  const alert = panel(page).getByRole('alert');
  await expect(alert).toContainText(BUDGET);
  await expect(note).toBeFocused();
  await expect(note).toHaveValue('그냥 기분이 좋다');

  await page.keyboard.press('Enter');
  await expect(alert).toHaveText('AI가 제시간에 답하지 않았습니다. 다시 시도하거나 할 일을 직접 적어 주세요.');
  // Still ready: the note stays for another try.
  await expect(note).toBeVisible();

  await page.keyboard.press('Enter');
  await expect(alert).toHaveCount(0);
  await expect(status(page)).toHaveText('할 일로 읽을 부분을 찾지 못했습니다.');
  await expect(note).toBeFocused();
  await expect(panel(page).locator('.capture-draft')).toHaveCount(0);
  await expect(panel(page).locator('.capture-leftover-text')).toHaveText('그냥 기분이 좋다');
  await expect(panel(page).locator('.capture-foot')).toHaveCount(0);

  // The budget's refusal offers the settings.
  await failPlannerNext(page, 'planner_parse_tasks', { code: 'budget_exceeded', message: BUDGET, issues: [] });
  await page.keyboard.press('Enter');
  await panel(page).getByRole('alert').getByRole('button', { name: 'AI 도우미 설정 열기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '연결', exact: true })).toBeVisible();
});

test('in the calendar a note becomes appointments: timed ones are added at once, one without a time gets it in the 약속 dialog', async ({ page }) => {
  await setup(page, { captures: [{
    drafts: [
      plannerCommitmentDraft({ title: '치과', date: '2026-12-01', start_at: at('15:00', '2026-12-01'), end_at: at('16:00', '2026-12-01'), notes: ['duration_defaulted'] }),
      plannerCommitmentDraft({ title: '영어 회화', date: '2026-11-25', rrule: 'FREQ=WEEKLY;BYDAY=WE;UNTIL=20261223', start_at: at('07:00', '2026-11-25'), end_at: at('08:30', '2026-11-25'), notes: ['repeats_weekly', 'meridiem_assumed'] }),
      plannerCommitmentDraft({ title: '동창 모임', date: '2026-11-28', start_at: null, end_at: null, notes: ['date_assumed'] }),
    ],
    leftover: '',
  }] });
  await navigate(page, '캘린더');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('캘린더');
  await openCapture(page);
  const note = panel(page).getByRole('textbox', { name: '약속 메모', exact: true });
  await expect(note).toBeFocused();
  await page.keyboard.insertText('12월 1일 3시 치과, 매주 수요일 7시 반부터 영어 회화 12월 23일까지, 토요일 동창 모임');
  await panel(page).getByRole('button', { name: '읽기', exact: true }).click();
  await expect(panel(page).getByRole('heading', { name: '읽은 약속', exact: true })).toBeFocused();
  await expect(status(page)).toHaveText('약속 3개를 읽었습니다. 추가할 초안을 고른 뒤 추가해 주세요.');
  expect((await calls(page, 'planner_parse_commitments'))[0].capture).toEqual({ text: '12월 1일 3시 치과, 매주 수요일 7시 반부터 영어 회화 12월 23일까지, 토요일 동창 모임' });

  await expect(draft(page, '치과').locator('.capture-when')).toHaveText('12월 1일 (화) 오후 3:00–4:00');
  await expect(draft(page, '치과').locator('.capture-note')).toHaveText(['끝 시각은 1시간 뒤로 잡음']);
  await expect(draft(page, '영어 회화').locator('.notice-meta')).toHaveText('11월 25일 (수) 오전 7:00–8:30 매주 수 · 12월 23일 (수)까지');
  await expect(draft(page, '동창 모임').locator('.capture-when')).toHaveText('11월 28일 (토) · 시각 없음');
  await expect(draft(page, '동창 모임').locator('.capture-note')).toHaveText(['시각 필요', '날짜는 가장 가까운 날로 짐작함']);
  // Without a time it cannot be added as it is.
  await expect(panel(page).getByRole('checkbox', { name: '동창 모임', exact: true })).toBeDisabled();
  await expect(panel(page).getByRole('checkbox', { name: '동창 모임', exact: true })).not.toBeChecked();

  await panel(page).getByRole('button', { name: '영어 회화 시각을 오후로 바꾸기', exact: true }).click();
  await expect(draft(page, '영어 회화').locator('.capture-when')).toHaveText('11월 25일 (수) 오후 7:00–8:30');
  await panel(page).getByRole('button', { name: '약속 2개 추가', exact: true }).click();
  await expect(status(page)).toHaveText('약속 2개를 추가했습니다.');
  expect(await calls(page, 'planner_create_commitment')).toEqual([
    { commitment: { title: '치과', start_at: at('15:00', '2026-12-01'), end_at: at('16:00', '2026-12-01'), time_zone: 'Asia/Seoul' } },
    { commitment: { title: '영어 회화', start_at: at('19:00', '2026-11-25'), end_at: at('20:30', '2026-11-25'), time_zone: 'Asia/Seoul', rrule: 'FREQ=WEEKLY;BYDAY=WE;UNTIL=20261223' } },
  ]);
  // The month reads again.
  await expect(page.locator('[data-day="2026-11-25"]')).toContainText('영어 회화');
  await expect(page.locator('[data-day="2026-12-02"]')).toContainText('영어 회화');

  // The 약속 dialog asks for the time the note did not give.
  await panel(page).getByRole('button', { name: '동창 모임 시각 정하기', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '약속 추가', exact: true });
  await expect(dialog.getByRole('note')).toHaveText('메모에 시각이 없었습니다. 시작과 끝 시각을 정한 뒤 추가해 주세요.');
  await expect(dialog.getByLabel('제목', { exact: true })).toHaveValue('동창 모임');
  await expect(dialog.getByLabel('날짜', { exact: true })).toHaveValue('2026-11-28');
  const start = dialog.getByRole('group', { name: '시작 시각', exact: true });
  await expect(start.getByRole('button', { name: '오전', exact: true })).toBeFocused();
  await start.getByRole('button', { name: '오후', exact: true }).click();
  await start.getByRole('combobox', { name: '시', exact: true }).selectOption('6');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(status(page)).toHaveText('‘동창 모임’ 약속을 추가했습니다.');
  await expect(draft(page, '동창 모임')).toContainText('추가함');
  await expect(note).toHaveValue('');
  const saved = (await plannerCommitments(page)).find((item) => item.title === '동창 모임');
  expect(saved).toMatchObject({ start_at: at('18:00', '2026-11-28'), end_at: at('19:00', '2026-11-28'), time_zone: 'Asia/Seoul', rrule: null });
  await expect(page.locator('[data-day="2026-11-28"]')).toContainText('동창 모임');
});

test('at 640 px the panel and its drafts fit the page and the calendar', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  const long = '아주 긴 제목의 할 일 초안이 좁은 화면에서도 줄을 바꿔 들어가는지 보는 제목';
  await setup(page, { captures: [
    { drafts: [plannerTaskDraft({ title: long, due_at: at('09:00', '2026-11-25'), notes: ['date_assumed', 'meridiem_assumed'] }), plannerTaskDraft({ title: '장보기' })], leftover: '읽지 못한 긴 부분 '.repeat(8) },
    { drafts: [plannerCommitmentDraft({ title: long, start_at: null, end_at: null, notes: ['date_assumed'] })], leftover: '' },
  ] });
  await openTodos(page);
  await openCapture(page);
  await page.keyboard.insertText(long);
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-draft')).toHaveCount(2);
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
  expect(await fits()).toBe(true);
  const box = await panel(page).boundingBox();
  expect(box!.x + box!.width).toBeLessThanOrEqual(640);

  await navigate(page, '캘린더');
  await openCapture(page);
  await page.keyboard.insertText(long);
  await page.keyboard.press('Enter');
  await expect(panel(page).locator('.capture-draft')).toHaveCount(1);
  expect(await fits()).toBe(true);
  const calendarBox = await panel(page).boundingBox();
  expect(calendarBox!.x + calendarBox!.width).toBeLessThanOrEqual(640);
});
