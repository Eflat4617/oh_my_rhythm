import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerTask, failPlannerNext, mockPlanner, plannerState, plannerTask } from './planner-fixture';
import type { CalendarTodo, PlannerTask } from '../../src/lib/types';

// 할 일 (PlannerTasks.svelte): the planner's tasks grouped by due, written with
// the version last read. Only the IPC boundary is mocked (planner-fixture.ts).
// It is Tuesday 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const allDay = (date: string) => ({ due_at: `${date}T15:00:00.000Z`, due_all_day: true, due_date: date });
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
// The sample week: one task in every due group.
const week = [
  task(1, '장학금 서류', allDay('2026-11-23')),
  task(2, '보고서 제출', { due_at: '2026-11-24T09:00:00.000Z', reminder_minutes: 30 }),
  task(3, '세미나 신청', allDay('2026-11-25')),
  task(4, '팀 회의 준비', { due_at: '2026-11-28T00:00:00.000Z' }),
  task(5, '기말 발표', allDay('2026-12-15')),
  task(6, '책 정리', { description: '전공 서적은 따로' }),
];

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

const group = (page: Page, name: string) => page.getByRole('list', { name, exact: true });
const titles = (page: Page, name: string) => group(page, name).locator('.task-title');
const feedback = (page: Page) => page.locator('.planner-tasks .archive-feedback');
const badge = (page: Page) => page.locator('#nav-count-todos');

test('open tasks are grouped by due and the sidebar counts those due by today', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: week });
  await page.goto('/');
  // Overdue and due today count; the badge is visible text and a description.
  await expect(badge(page)).toHaveText('오늘까지 할 일 2개');
  await expect(page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '할 일', exact: true })).toHaveAccessibleDescription('오늘까지 할 일 2개');
  await openTodos(page);

  await expect(page.locator('.task-section h2')).toHaveText(['지난 마감 1개', '오늘 1개', '내일 1개', '7일 안 1개', '이후 1개', '마감 없음 1개']);
  await expect(group(page, '지난 마감')).toContainText('마감 지남 · 11월 23일');
  await expect(group(page, '오늘')).toContainText('오늘 마감 오후 6:00');
  await expect(group(page, '오늘')).toContainText('알림 30분 전');
  await expect(group(page, '내일')).toContainText('마감 11월 25일 · D-1');
  await expect(group(page, '7일 안')).toContainText('마감 11월 28일 오전 9:00 · D-4');
  await expect(group(page, '이후')).toContainText('마감 12월 15일 · D-21');
  await expect(group(page, '마감 없음')).toContainText('전공 서적은 따로');
  // A timed due that passed today is overdue, not today's.
  await page.clock.setFixedTime(new Date('2026-11-24T18:30:00+09:00'));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(titles(page, '지난 마감')).toHaveText(['장학금 서류', '보고서 제출']);
  await expect(group(page, '오늘')).toHaveCount(0);
});

test('tasks are added, edited, completed and deleted from the keyboard', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: week });
  await page.goto('/');
  await openTodos(page);

  const add = page.getByRole('button', { name: '할 일 추가', exact: true });
  await add.focus();
  await page.keyboard.press('Enter');
  const title = page.getByRole('textbox', { name: '제목', exact: true });
  await expect(title).toBeFocused();
  // One input event, as an IME commits Hangul (typing it key by key can reorder under load).
  await page.keyboard.insertText('발표 자료 만들기');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  await expect(add).toBeFocused();
  await expect(titles(page, '마감 없음')).toHaveText(['책 정리', '발표 자료 만들기']);
  await expect(title).toHaveCount(0);

  // Escape leaves the task as it was and returns to its edit button.
  const edit = page.getByRole('button', { name: '책 정리 수정', exact: true });
  await edit.focus();
  await page.keyboard.press('Enter');
  await expect(title).toBeFocused();
  await expect(title).toHaveValue('책 정리');
  await expect(page.getByRole('textbox', { name: '메모 (선택)', exact: true })).toHaveValue('전공 서적은 따로');
  await title.fill('책장 정리');
  await page.keyboard.press('Escape');
  await expect(title).toHaveCount(0);
  await expect(edit).toBeFocused();
  expect((await plannerState(page)).tasks.find((item) => item.id === id(6))?.title).toBe('책 정리');

  await page.keyboard.press('Enter');
  await title.fill('책장 정리');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  await expect(page.getByRole('button', { name: '책장 정리 수정', exact: true })).toBeFocused();
  const renamed = (await plannerState(page)).tasks.find((item) => item.id === id(6));
  expect(renamed).toMatchObject({ title: '책장 정리', description: '전공 서적은 따로', due_at: null, version: 2 });
  // Only the changed field is sent.
  const patches = await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'planner_update_task').map((call: any) => call.args));
  expect(patches).toEqual([{ id: id(6), expectedVersion: 1, patch: { title: '책장 정리' } }]);

  // Completing moves focus to the next task, and the badge follows.
  await page.getByRole('checkbox', { name: '보고서 제출 완료 표시', exact: true }).focus();
  await page.keyboard.press('Space');
  await expect(feedback(page)).toHaveText('할 일을 완료했습니다.');
  await expect(page.getByRole('checkbox', { name: '세미나 신청 완료 표시', exact: true })).toBeFocused();
  await expect(group(page, '오늘')).toHaveCount(0);
  await expect(badge(page)).toHaveText('오늘까지 할 일 1개');
  expect((await plannerState(page)).tasks.find((item) => item.id === id(2))).toMatchObject({ status: 'done', version: 2 });

  // Deleting asks first; cancelling keeps the task.
  const remove = page.getByRole('button', { name: '장학금 서류 삭제', exact: true });
  await remove.focus();
  await page.keyboard.press('Enter');
  await expect.poll(() => dialogMessages(page)).toEqual(["'장학금 서류' 할 일을 삭제할까요?"]);
  await expect(titles(page, '지난 마감')).toHaveText(['장학금 서류']);
  await answerDialogs(page, 'ok');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 삭제했습니다.');
  await expect(group(page, '지난 마감')).toHaveCount(0);
  await expect(page.getByRole('checkbox', { name: '세미나 신청 완료 표시', exact: true })).toBeFocused();
  await expect(badge(page)).toHaveCount(0);
  expect((await plannerState(page)).tasks.map((item) => item.id)).not.toContain(id(1));
});

test('dues and reminders are read and written in the owner\'s zone', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openTodos(page);
  await expect(page.getByRole('heading', { level: 2, name: '남은 할 일이 없습니다', exact: true })).toBeVisible();

  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  const time = page.getByRole('group', { name: '시간 (선택)', exact: true });
  const reminder = page.getByRole('combobox', { name: '알림', exact: true });
  // Without a day there is no time or reminder to pick.
  await expect(time.getByRole('combobox', { name: '시', exact: true })).toBeDisabled();
  await expect(reminder).toBeDisabled();
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('중간 보고서');
  await page.getByLabel('마감 날짜 (선택)').fill('2026-11-26');
  await time.getByRole('button', { name: '오후', exact: true }).click();
  await time.getByRole('combobox', { name: '시', exact: true }).selectOption('6');
  await time.getByRole('combobox', { name: '분', exact: true }).selectOption('30');
  await reminder.selectOption({ label: '1시간 전' });
  await expect(page.getByText('Rhythm이 열려 있고 알림·백그라운드에서 알림을 켠 동안 보냅니다.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  await expect(group(page, '7일 안')).toContainText('마감 11월 26일 오후 6:30 · D-2');
  await expect(group(page, '7일 안')).toContainText('알림 1시간 전');
  let [saved] = (await plannerState(page)).tasks;
  expect(saved).toMatchObject({ title: '중간 보고서', due_at: '2026-11-26T09:30:00.000Z', due_all_day: false, reminder_minutes: 60 });

  // Without the time the due covers the day, and a timed reminder is no longer offered.
  await page.getByRole('button', { name: '중간 보고서 수정', exact: true }).click();
  await expect(page.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-26');
  await expect(time.getByRole('combobox', { name: '시', exact: true })).toHaveValue('6');
  await time.getByRole('combobox', { name: '시', exact: true }).selectOption({ label: '시간 없음' });
  await expect(reminder.locator('option:checked')).toHaveText('알림 없음');
  await expect(reminder.locator('option')).toHaveText(['알림 없음', '당일 오전 9:00', '전날 오전 9:00']);
  await reminder.selectOption({ label: '전날 오전 9:00' });
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  await expect(group(page, '7일 안')).toContainText('마감 11월 26일 · D-2');
  await expect(group(page, '7일 안')).toContainText('알림 전날 오전 9:00');
  [saved] = (await plannerState(page)).tasks;
  expect(saved).toMatchObject({ due_all_day: true, due_date: '2026-11-26', reminder_minutes: 1440, version: 2 });

  // Clearing the day clears the due and its reminder.
  await page.getByRole('button', { name: '중간 보고서 수정', exact: true }).click();
  await page.getByLabel('마감 날짜 (선택)').fill('');
  await expect(reminder).toBeDisabled();
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(titles(page, '마감 없음')).toHaveText(['중간 보고서']);
  [saved] = (await plannerState(page)).tasks;
  expect(saved).toMatchObject({ due_at: null, due_date: null, reminder_minutes: null, version: 3 });
});

test('finished tasks wait behind a disclosure, latest first, and can be reopened', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [
    task(1, '열린 일'),
    task(2, '먼저 끝낸 일', { status: 'done', updated_at: '2026-11-20T01:00:00.000Z' }),
    task(3, '나중에 끝낸 일', { status: 'done', updated_at: '2026-11-22T01:00:00.000Z' }),
  ] });
  await page.goto('/');
  await openTodos(page);
  await expect(titles(page, '마감 없음')).toHaveText(['열린 일']);
  await page.getByText('완료한 할 일', { exact: true }).click();
  await expect(page.locator('.task-history summary')).toHaveText('완료한 할 일 2개');
  await expect(titles(page, '완료한 할 일')).toHaveText(['나중에 끝낸 일', '먼저 끝낸 일']);
  await expect(group(page, '완료한 할 일').getByRole('button', { name: '나중에 끝낸 일 수정' })).toHaveCount(0);

  const reopen = page.getByRole('checkbox', { name: '나중에 끝낸 일 완료함', exact: true });
  await expect(reopen).toBeChecked();
  await reopen.click();
  await expect(feedback(page)).toHaveText('할 일을 다시 열었습니다.');
  await expect(titles(page, '마감 없음')).toHaveText(['열린 일', '나중에 끝낸 일']);
  await expect(page.getByRole('checkbox', { name: '나중에 끝낸 일 완료 표시', exact: true })).toBeFocused();
  await expect(titles(page, '완료한 할 일')).toHaveText(['먼저 끝낸 일']);
  expect((await plannerState(page)).tasks.find((item) => item.id === id(3))).toMatchObject({ status: 'todo', version: 2 });
});

test('a failed load or write keeps what was typed and says why', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [task(1, '보고서')] });
  await page.goto('/');
  await expect(page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '할 일', exact: true })).toBeVisible();
  // The page and the sidebar count both read the list once.
  const internal = { code: 'internal_error' as const, message: '계획 데이터를 저장하지 못했습니다.', issues: [] };
  await failPlannerNext(page, 'planner_list_open_tasks', internal, 2);
  await openTodos(page);
  await expect(page.getByRole('alert')).toContainText('할 일을 불러오지 못했습니다. 잠시 뒤 다시 시도해 주세요.');
  await expect(page.getByRole('button', { name: '할 일 추가', exact: true })).toBeDisabled();
  await page.getByRole('button', { name: '다시 시도', exact: true }).click();
  await expect(titles(page, '마감 없음')).toHaveText(['보고서']);
  await expect(page.getByRole('alert')).toHaveCount(0);

  await failPlannerNext(page, 'planner_create_task', internal);
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('발표 준비');
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(page.locator('.task-form').getByRole('alert')).toHaveText('계획 데이터를 저장하지 못했습니다.');
  await expect(page.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('발표 준비');
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  await expect(titles(page, '마감 없음')).toHaveText(['보고서', '발표 준비']);

  // A refused completion leaves the box unchecked.
  await failPlannerNext(page, 'planner_complete_task', { code: 'forbidden', message: '계획 확장 기능이 꺼져 있습니다.', issues: [] });
  const box = page.getByRole('checkbox', { name: '보고서 완료 표시', exact: true });
  await box.click();
  await expect(page.getByRole('alert')).toHaveText('계획 확장 기능이 꺼져 있습니다.');
  await expect(box).not.toBeChecked();
  expect((await plannerState(page)).tasks[0].status).toBe('todo');
});

test('a task changed or deleted elsewhere is read again instead of overwritten', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [task(1, '보고서'), task(2, '발표'), task(3, '면담')] });
  await page.goto('/');
  await openTodos(page);

  await changePlannerTask(page, id(1), { title: '보고서 (다른 기기)' });
  await page.getByRole('checkbox', { name: '보고서 완료 표시', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('그사이 다른 곳에서 할 일이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  const changed = page.getByRole('checkbox', { name: '보고서 (다른 기기) 완료 표시', exact: true });
  await expect(changed).not.toBeChecked();
  expect((await plannerState(page)).tasks[0]).toMatchObject({ status: 'todo', version: 2 });
  await changed.click();
  await expect(feedback(page)).toHaveText('할 일을 완료했습니다.');
  expect((await plannerState(page)).tasks[0]).toMatchObject({ status: 'done', version: 3 });

  // What was typed stays and the rest takes the other device's change; saving again writes only the typed field.
  await page.getByRole('button', { name: '발표 수정', exact: true }).click();
  await changePlannerTask(page, id(2), { description: '다른 기기의 메모' });
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('발표 리허설');
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.locator('.task-form').getByRole('alert')).toHaveText('그사이 다른 곳에서 이 할 일이 바뀌어 최신 내용을 다시 불러왔습니다. 고친 내용을 확인한 뒤 다시 저장해 주세요.');
  await expect(page.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('발표 리허설');
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  expect((await plannerState(page)).tasks.find((item) => item.id === id(2))).toMatchObject({ title: '발표 리허설', description: '다른 기기의 메모', version: 3 });

  await page.getByRole('button', { name: '면담 수정', exact: true }).click();
  await changePlannerTask(page, id(3), { deleted: true });
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('교수 면담');
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('이 할 일은 그사이 다른 곳에서 삭제되었습니다.');
  await expect(page.getByRole('textbox', { name: '제목', exact: true })).toHaveCount(0);
  await expect(page.locator('.task-title', { hasText: '면담' })).toHaveCount(0);
});

test('a task made from a notice opens it, and one from eClass opens 과제·마감', async ({ page }) => {
  const notice = task(1, '장학금 신청', { ...allDay('2026-11-26'), origin: { kind: 'notice', reference: ['computing-updates', '1001'] } });
  const trashed = task(2, '설문 참여', { ...allDay('2026-11-27'), origin: { kind: 'notice', reference: ['computing-updates', '1002'] } });
  const undated = task(3, '공지 다시 읽기', { origin: { kind: 'notice', reference: ['computing-updates', '1003'] } });
  const eclass = task(4, '실습 과제 2', { origin: { kind: 'cybercampus', reference: ['A1', 'report', '1'] } });
  const row = (item: PlannerTask, day: string, document_id: number | null): CalendarTodo => ({ id: item.id, title: item.title, day, time: null, memo: '', done: false, document_id, reminder_minutes: null });
  await mockDesktop(page, { extensions: { planner: true }, calendarTodos: [row(notice, '2026-11-26', 1), row(trashed, '2026-11-27', null)] });
  await mockPlanner(page, { tasks: [notice, trashed, undated, eclass] });
  await page.goto('/');
  await openTodos(page);
  await expect(group(page, '7일 안')).toContainText('공지에서 만듦');
  await expect(group(page, '마감 없음')).toContainText('사이버캠퍼스 과제에서 만듦');
  // Without a due the notice cannot be found yet; the task still says where it came from.
  await expect(page.getByRole('button', { name: '공지 다시 읽기 원문 보기' })).toHaveCount(0);

  const source = page.getByRole('button', { name: '장학금 신청 원문 보기', exact: true });
  await source.click();
  await expect(page.locator('.reader-header h2')).toHaveText('한국어 공지 01');
  await page.getByRole('button', { name: /목록으로 돌아가기/ }).click();
  await expect(source).toBeFocused();

  await page.getByRole('button', { name: '설문 참여 원문 보기', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('원문 공지를 열 수 없습니다. 휴지통에 있거나 삭제되었을 수 있습니다.');

  await page.getByRole('button', { name: '실습 과제 2 과제·마감에서 보기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: '과제·마감', exact: true })).toBeVisible();
});

test('the page and its form fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [task(1, '아주 긴 제목의 할 일 '.repeat(6).trim(), { ...allDay('2026-11-26'), reminder_minutes: 1440, description: '메모 '.repeat(80) })] });
  await page.goto('/');
  await openTodos(page);
  await expect(page.getByRole('button', { name: /수정$/ })).toBeVisible();
  await page.getByRole('button', { name: /수정$/ }).click();
  await expect(page.getByRole('button', { name: '저장', exact: true })).toBeVisible();
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});

test('a task\'s details set its priority, the tasks to finish first and how it is split', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [task(1, '자료 조사'), task(2, '개요 잡기'), task(3, '초안 쓰기', allDay('2026-11-25'))] });
  await page.goto('/');
  await openTodos(page);

  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('발표 연습');
  // A new task starts with its details folded and at the defaults.
  const more = page.locator('.task-more');
  await expect(more).not.toHaveAttribute('open', '');
  await expect(more.locator('summary')).toHaveText('자세히예상 시간, 우선순위, 먼저 할 일, 나눠서 하기');
  await more.locator('summary').click();
  const priority = page.getByRole('combobox', { name: '우선순위', exact: true });
  await expect(priority.locator('option')).toHaveText(['1 · 가장 높음', '2 · 높음', '3 · 보통', '4 · 낮음']);
  await expect(priority).toHaveValue('2');
  await priority.selectOption({ label: '1 · 가장 높음' });

  // Other open tasks are offered under the page's headings; a picked one leaves the picker.
  const picker = page.getByRole('combobox', { name: '먼저 할 일 고르기', exact: true });
  await expect(picker.locator('optgroup')).toHaveCount(2);
  await expect(picker.locator('optgroup').first()).toHaveAttribute('label', '내일');
  await expect(picker.locator('option')).toHaveText(['할 일 고르기', '초안 쓰기', '자료 조사', '개요 잡기']);
  const add = page.getByRole('button', { name: '더하기', exact: true });
  await expect(add).toBeDisabled();
  await picker.selectOption({ label: '자료 조사' });
  await add.click();
  await picker.selectOption({ label: '개요 잡기' });
  await add.click();
  const firsts = page.getByRole('list', { name: '먼저 할 일', exact: true });
  await expect(firsts.locator('.task-first-title')).toHaveText(['자료 조사', '개요 잡기']);
  await expect(picker.locator('option')).toHaveText(['할 일 고르기', '초안 쓰기']);
  await page.getByRole('button', { name: '먼저 할 일에서 개요 잡기 빼기', exact: true }).click();
  await expect(page.getByRole('button', { name: '먼저 할 일에서 자료 조사 빼기', exact: true })).toBeFocused();
  await expect(firsts.locator('.task-first-title')).toHaveText(['자료 조사']);
  await expect(firsts.locator('.task-first-note')).toHaveCount(0);

  // A sitting's length counts only for a task that may be split; its ends never cross.
  const sitting = page.getByRole('group', { name: '한 번에 할 시간', exact: true });
  const shortest = sitting.getByRole('combobox', { name: '최소', exact: true });
  const longest = sitting.getByRole('combobox', { name: '최대', exact: true });
  await expect(shortest).toBeDisabled();
  await expect(shortest.locator('option:checked')).toHaveText('30분');
  await expect(longest.locator('option:checked')).toHaveText('1시간 30분');
  await page.getByRole('checkbox', { name: '여러 번에 나눠서 해도 됨', exact: true }).check();
  await expect(page.getByText('계획할 때 블록 하나를 이 길이 안에서 잡습니다.', { exact: true })).toBeVisible();
  await shortest.selectOption({ label: '45분' });
  await longest.selectOption({ label: '25분' });
  await expect(shortest.locator('option:checked')).toHaveText('25분');
  await longest.selectOption({ label: '2시간' });
  await expect(more.locator('summary')).toHaveText('자세히우선순위 가장 높음 · 먼저 할 일 1개 · 나눠서 함');
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  const created = await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'planner_create_task').map((call: any) => call.args));
  expect(created).toEqual([{ task: { title: '발표 연습', priority: 1, depends_on: [id(1)], splittable: true, session: { min_minutes: 25, max_minutes: 120 } } }]);
  const row = group(page, '마감 없음').getByRole('listitem').filter({ hasText: '발표 연습' });
  await expect(row).toContainText('우선순위 가장 높음');
  await expect(row).toContainText('먼저 할 일: 자료 조사');
  await expect(page.locator('.task-form')).toHaveCount(0);

  // A task with details opens them; only what changed is sent.
  await page.getByRole('button', { name: '발표 연습 수정', exact: true }).click();
  await expect(more).toHaveAttribute('open', '');
  await expect(priority).toHaveValue('1');
  await expect(longest.locator('option:checked')).toHaveText('2시간');
  await priority.selectOption({ label: '3 · 보통' });
  await page.getByRole('checkbox', { name: '여러 번에 나눠서 해도 됨', exact: true }).uncheck();
  await expect(shortest).toBeDisabled();
  await expect(page.getByText('계획할 때 한 블록으로 잡습니다.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  const patches = await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'planner_update_task').map((call: any) => call.args.patch));
  expect(patches).toEqual([{ priority: 3, splittable: false }]);
  await expect(row).toContainText('우선순위 보통');
  await expect(page.locator('.task-form')).toHaveCount(0);
  const saved = (await plannerState(page)).tasks.find((item) => item.title === '발표 연습');
  expect(saved).toMatchObject({ priority: 3, depends_on: [id(1)], splittable: false, session: { min_minutes: 25, max_minutes: 120 }, version: 2 });

  // A finished task no longer holds the row back; the form still names it.
  await page.getByRole('checkbox', { name: '자료 조사 완료 표시', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 완료했습니다.');
  await expect(row).not.toContainText('먼저 할 일');
  await page.getByRole('button', { name: '발표 연습 수정', exact: true }).click();
  await expect(firsts.locator('.task-first-title')).toHaveText(['자료 조사']);
  await expect(firsts.locator('.task-first-note')).toHaveText(['완료']);
  await expect(picker.locator('option')).toHaveText(['할 일 고르기', '초안 쓰기', '개요 잡기']);
});

test('a task cannot wait for one that waits for it, nor for one deleted meanwhile', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [
    task(1, '자료 조사'),
    task(2, '초안 쓰기', { depends_on: [id(1)] }),
    task(3, '최종 검토', { depends_on: [id(2)] }),
    task(4, '발표 준비'),
  ] });
  await page.goto('/');
  await openTodos(page);
  await expect(group(page, '마감 없음').getByRole('listitem').filter({ hasText: '최종 검토' })).toContainText('먼저 할 일: 초안 쓰기');

  // Tasks that wait for this one, directly or not, cannot come first.
  await page.getByRole('button', { name: '자료 조사 수정', exact: true }).click();
  await page.locator('.task-more summary').click();
  const picker = page.getByRole('combobox', { name: '먼저 할 일 고르기', exact: true });
  await expect(picker.locator('option')).toHaveText(['할 일 고르기', '초안 쓰기 · 이 할 일을 기다림', '최종 검토 · 이 할 일을 기다림', '발표 준비']);
  await expect(picker.locator('option', { hasText: '초안 쓰기' })).toBeDisabled();
  await expect(picker.locator('option', { hasText: '최종 검토' })).toBeDisabled();
  await picker.selectOption({ label: '발표 준비' });
  await page.getByRole('button', { name: '더하기', exact: true }).click();

  // Another device makes the pick wait for this task: the save is refused and the pick says why.
  await changePlannerTask(page, id(4), { depends_on: [id(3)] });
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.locator('.task-form').getByRole('alert')).toHaveText('할 일끼리 서로를 기다리게 됩니다. 먼저 할 일을 다시 골라 주세요.');
  const firsts = page.getByRole('list', { name: '먼저 할 일', exact: true });
  await expect(firsts.locator('.task-first-title')).toHaveText(['발표 준비']);
  await expect(firsts.locator('.task-first-note')).toHaveText(['이 할 일을 기다림']);
  expect((await plannerState(page)).tasks.find((item) => item.id === id(1))).toMatchObject({ depends_on: [], version: 1 });
  await page.getByRole('button', { name: '먼저 할 일에서 발표 준비 빼기', exact: true }).click();
  await expect(picker).toBeFocused();
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.locator('.task-form')).toHaveCount(0);
  await expect(group(page, '마감 없음').getByRole('listitem').filter({ hasText: '발표 준비' })).toContainText('먼저 할 일: 최종 검토');

  // A pick deleted elsewhere before the save leaves the form, which keeps the rest.
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('리허설');
  await page.locator('.task-more summary').click();
  await picker.selectOption({ label: '자료 조사' });
  await page.getByRole('button', { name: '더하기', exact: true }).click();
  await changePlannerTask(page, id(1), { deleted: true });
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(page.locator('.task-form').getByRole('alert')).toHaveText('먼저 할 일로 고른 할 일이 그사이 삭제되어 목록에서 뺐습니다. 확인한 뒤 다시 저장해 주세요.');
  await expect(firsts).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('리허설');
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  expect((await plannerState(page)).tasks.find((item) => item.title === '리허설')).toMatchObject({ depends_on: [] });
});

test('a task\'s details fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  const long = '아주 긴 제목의 할 일 '.repeat(6).trim();
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [task(1, long), task(2, '보고서', { depends_on: [id(1)], splittable: true, session: { min_minutes: 15, max_minutes: 240 } })] });
  await page.goto('/');
  await openTodos(page);
  await page.getByRole('button', { name: '보고서 수정', exact: true }).click();
  await expect(page.locator('.task-more')).toHaveAttribute('open', '');
  await expect(page.getByRole('button', { name: `먼저 할 일에서 ${long} 빼기`, exact: true })).toBeVisible();
  await expect(page.getByRole('group', { name: '한 번에 할 시간', exact: true }).getByRole('combobox', { name: '최대', exact: true })).toBeVisible();
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});
