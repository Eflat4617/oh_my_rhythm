import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate, openSettings } from './fixture';
import { changePlannerCommitment, failPlannerNext, mockPlanner, plannerBlock, plannerCommitment, plannerCommitments, plannerState, plannerTask } from './planner-fixture';
import type { CalendarTodo, PlannerBlock, PlannerCommitment, PlannerPlan } from '../../src/lib/types';

// 약속 (CommitmentDialog.svelte): appointments in the 캘린더 month and day
// panel and in 설정 › 계획 (PlannerCommitments.svelte) while 계획 is on. Only
// the IPC boundary is mocked (planner-fixture.ts). It is Tuesday 2026-11-24,
// 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
// Seoul wall time of 2026-11-24 (or another day) as an instant.
const at = (time: string, date = '2026-11-24') => new Date(`${date}T${time}:00+09:00`).toISOString();
const appointment = (n: number, title: string, start: string, end: string, overrides: Partial<PlannerCommitment> = {}) =>
  plannerCommitment({ id: id(n), title, start_at: start, end_at: end, ...overrides });
const club = appointment(0xc1, '동아리 회의', at('14:00', '2026-11-25'), at('15:30', '2026-11-25'));
const english = appointment(0xc2, '영어 회화', at('19:00', '2026-11-23'), at('20:15', '2026-11-23'), { rrule: 'FREQ=WEEKLY;BYDAY=MO,WE' });
const monthly = appointment(0xc3, '월례 회의', at('18:00', '2026-11-26'), at('19:00', '2026-11-26'), { rrule: 'FREQ=MONTHLY;BYMONTHDAY=26' });
const imported = appointment(0xc4, '팀 미팅', at('13:00', '2026-11-25'), at('14:00', '2026-11-25'), { source: 'google' });

const report = plannerTask({ id: id(1), title: '보고서' });
const PLAN = id(0xd1);
const block = (n: number, taskId: string, start: string, end: string, overrides: Partial<PlannerBlock> = {}) =>
  ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd2), task_id: taskId, start_at: start, end_at: end, ...overrides }), plan_id: PLAN });
const plan = (taskIds: string[]): PlannerPlan => ({
  id: PLAN, scope: { task_ids: taskIds }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
  horizon: { start: at('09:00'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 2,
  created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
});

async function openCalendar(page: Page) {
  await navigate(page, '캘린더');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('캘린더');
}

async function openDay(page: Page, date: string, label: string) {
  await page.locator(`[data-day="${date}"]`).click();
  const panel = page.getByRole('region', { name: new RegExp(label) });
  return { panel, list: panel.getByRole('list', { name: `${label} 일정` }) };
}

async function openPlanner(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '약속', exact: true })).toBeVisible();
}

test('the month shows appointments, the day panel their times beside the day\'s blocks, and a weekly one is added', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks: [report], plans: [plan([report.id])], commitments: [club],
    blocks: [block(0xb1, report.id, at('09:00', '2026-11-25'), at('10:00', '2026-11-25'))] });
  await page.goto('/');
  await openCalendar(page);
  const wednesday = page.locator('[data-day="2026-11-25"]');
  await expect(wednesday).toHaveAccessibleName('11월 25일 수요일, 약속 1개');
  await expect(wednesday).toContainText('동아리 회의');
  // Blocks are the day's detail, not the month's.
  await expect(wednesday).not.toContainText('보고서');

  const { panel, list } = await openDay(page, '2026-11-25', '11월 25일');
  const rows = list.getByRole('listitem');
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toContainText('오전 9:00–10:00 보고서');
  await expect(rows.nth(0)).toContainText('블록 · 예정 · 1시간');
  await expect(rows.nth(1)).toContainText('오후 2:00–3:30 동아리 회의');
  await expect(rows.nth(1).locator('.event-meta')).toHaveText('약속');

  await panel.getByRole('button', { name: '약속 추가' }).click();
  const dialog = page.getByRole('dialog', { name: '약속 추가' });
  await expect(dialog.getByRole('textbox', { name: '제목' })).toBeFocused();
  await expect(dialog.getByLabel('날짜', { exact: true })).toHaveValue('2026-11-25');
  const add = dialog.getByRole('button', { name: '추가', exact: true });
  await expect(add).toBeDisabled();
  await dialog.getByRole('textbox', { name: '제목' }).fill('자료구조 수업');
  const start = dialog.getByRole('group', { name: '시작 시각', exact: true });
  const end = dialog.getByRole('group', { name: '끝나는 시각', exact: true });
  await start.getByRole('combobox', { name: '시' }).selectOption('10');
  await start.getByRole('combobox', { name: '분' }).selectOption('30');
  // The end keeps its hour after the start.
  await expect(end.getByRole('combobox', { name: '시' })).toHaveValue('11');
  await expect(end.getByRole('combobox', { name: '분' })).toHaveValue('30');
  await dialog.getByRole('group', { name: '반복', exact: true }).getByRole('button', { name: '매주', exact: true }).click();
  await expect(dialog.getByLabel('시작 날짜', { exact: true })).toHaveValue('2026-11-25');
  const days = dialog.getByRole('group', { name: '반복할 요일', exact: true });
  await expect(days.getByRole('button', { name: '수요일' })).toHaveAttribute('aria-pressed', 'true');
  await days.getByRole('button', { name: '금요일' }).click();
  await dialog.getByLabel('끝 날짜 (선택)').fill('2026-12-11');
  await add.click();
  await expect(dialog).toBeHidden();
  await expect(panel.getByRole('status')).toHaveText('약속을 추가했습니다.');
  expect(await plannerCommitments(page)).toContainEqual(expect.objectContaining({
    title: '자료구조 수업', start_at: at('10:30', '2026-11-25'), end_at: at('11:30', '2026-11-25'), time_zone: 'Asia/Seoul',
    rrule: 'FREQ=WEEKLY;BYDAY=WE,FR;UNTIL=20261211', source: 'manual', version: 1,
  }));
  // Every appointment write moves the hours' version.
  expect((await plannerState(page)).availability.version).toBe(2);
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(1)).toContainText('오전 10:30–11:30 자료구조 수업');
  await expect(rows.nth(1).locator('.event-meta')).toHaveText('약속 · 매주 수·금 · 12월 11일 (금)까지');
  await expect(wednesday).toHaveAccessibleName('11월 25일 수요일, 약속 2개');
  await expect(page.locator('[data-day="2026-11-27"]')).toHaveAccessibleName('11월 27일 금요일, 약속 1개');
  await expect(page.locator('[data-day="2026-11-26"]')).toHaveAccessibleName('11월 26일 목요일');

  // The repetition stops after its last day.
  await page.getByRole('button', { name: '다음 달' }).click();
  await expect(page.getByRole('heading', { name: '2026년 12월' })).toBeVisible();
  await expect(page.locator('[data-day="2026-12-11"]')).toHaveAccessibleName('12월 11일 금요일, 약속 1개');
  await expect(page.locator('[data-day="2026-12-16"]')).toHaveAccessibleName('12월 16일 수요일');
});

test('a change applies to every occurrence, another rule is kept, and the repetition can end or be deleted', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { commitments: [english, monthly] });
  await page.goto('/');
  await openCalendar(page);
  let { panel, list } = await openDay(page, '2026-11-25', '11월 25일');
  await expect(list.locator('.event-meta')).toHaveText(['약속 · 매주 월·수']);

  // Opened from Wednesday, the dialog edits the series from its first day.
  await list.getByRole('button', { name: /영어 회화/ }).click();
  let dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await expect(dialog.getByLabel('시작 날짜', { exact: true })).toHaveValue('2026-11-23');
  await expect(dialog.getByRole('group', { name: '반복', exact: true }).getByRole('button', { name: '매주', exact: true })).toHaveAttribute('aria-pressed', 'true');
  const days = dialog.getByRole('group', { name: '반복할 요일', exact: true });
  for (const [name, pressed] of [['월요일', 'true'], ['화요일', 'false'], ['수요일', 'true']]) await expect(days.getByRole('button', { name })).toHaveAttribute('aria-pressed', pressed);
  await expect(dialog).toContainText('바꾼 내용은 반복되는 모든 약속에 적용됩니다.');
  await dialog.getByRole('textbox', { name: '제목' }).fill('영어 회화 스터디');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(panel.getByRole('status')).toHaveText('약속을 고쳤습니다.');
  // Only the title was sent: the series keeps its start and rule.
  expect((await plannerCommitments(page)).find((item) => item.id === english.id)).toMatchObject({
    title: '영어 회화 스터디', start_at: english.start_at, end_at: english.end_at, rrule: english.rrule, version: 2,
  });
  await expect(list).toContainText('오후 7:00–8:15 영어 회화 스터디');

  // A rule this dialog does not write stays as it is.
  ({ panel, list } = await openDay(page, '2026-11-26', '11월 26일'));
  await expect(list.locator('.event-meta')).toHaveText(['약속 · 직접 지정한 반복']);
  await list.getByRole('button', { name: /월례 회의/ }).click();
  dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await expect(dialog.getByRole('button', { name: '직접 지정한 반복', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(dialog).toContainText('다른 곳에서 정한 반복 규칙입니다.');
  await dialog.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시' }).selectOption('8');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  expect((await plannerCommitments(page)).find((item) => item.id === monthly.id)).toMatchObject({
    start_at: monthly.start_at, end_at: at('20:00', '2026-11-26'), rrule: 'FREQ=MONTHLY;BYMONTHDAY=26',
  });

  // 반복 없음 leaves the first occurrence only.
  ({ panel, list } = await openDay(page, '2026-11-23', '11월 23일'));
  await list.getByRole('button', { name: /영어 회화 스터디/ }).click();
  dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await dialog.getByRole('button', { name: '반복 없음', exact: true }).click();
  await expect(dialog.getByLabel('날짜', { exact: true })).toHaveValue('2026-11-23');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  expect((await plannerCommitments(page)).find((item) => item.id === english.id)).toMatchObject({ rrule: null, version: 3 });
  await expect(page.locator('[data-day="2026-11-25"]')).toHaveAccessibleName('11월 25일 수요일');
  await expect(page.locator('[data-day="2026-11-23"]')).toHaveAccessibleName('11월 23일 월요일, 약속 1개');

  // Deleting asks first; cancelling keeps it.
  await list.getByRole('button', { name: /영어 회화 스터디/ }).click();
  dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await dialog.getByRole('button', { name: '삭제', exact: true }).click();
  await expect(dialog).toBeVisible();
  await answerDialogs(page, 'ok');
  await dialog.getByRole('button', { name: '삭제', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(panel.getByRole('status')).toHaveText('약속을 삭제했습니다.');
  expect(await dialogMessages(page)).toEqual(["'영어 회화 스터디' 약속을 삭제할까요?", "'영어 회화 스터디' 약속을 삭제할까요?"]);
  expect((await plannerCommitments(page)).map((item) => item.id)).toEqual([monthly.id]);
  await expect(list).toContainText('일정 없음');
  await expect(panel.getByRole('button', { name: '약속 추가' })).toBeFocused();
});

test('a change made elsewhere is read again, and an appointment deleted elsewhere is reported', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { commitments: [club] });
  await page.goto('/');
  await openCalendar(page);
  const { panel, list } = await openDay(page, '2026-11-25', '11월 25일');

  await list.getByRole('button', { name: /동아리 회의/ }).click();
  let dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await changePlannerCommitment(page, club.id, { title: '동아리 총회' });
  await dialog.getByRole('textbox', { name: '제목' }).fill('동아리 회의 (장소 변경)');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(panel.getByRole('alert')).toHaveText('그사이 다른 곳에서 약속이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.');
  await expect(list).toContainText('동아리 총회');

  // The version read again saves.
  await list.getByRole('button', { name: /동아리 총회/ }).click();
  dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await expect(dialog.getByRole('textbox', { name: '제목' })).toHaveValue('동아리 총회');
  await dialog.getByRole('group', { name: '시작 시각', exact: true }).getByRole('combobox', { name: '시' }).selectOption('3');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(panel.getByRole('status')).toHaveText('약속을 고쳤습니다.');
  await expect(panel.getByRole('alert')).toHaveCount(0);
  expect((await plannerCommitments(page))[0]).toMatchObject({ title: '동아리 총회', start_at: at('15:00', '2026-11-25'), end_at: at('16:30', '2026-11-25'), version: 3 });

  await list.getByRole('button', { name: /동아리 총회/ }).click();
  dialog = page.getByRole('dialog', { name: '약속 고치기' });
  await changePlannerCommitment(page, club.id, { deleted: true });
  await dialog.getByRole('textbox', { name: '제목' }).fill('정기 총회');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(panel.getByRole('alert')).toHaveText('이 약속은 그사이 다른 곳에서 삭제되었습니다.');
  await expect(list).toContainText('일정 없음');
});

test('an appointment from Google Calendar is read-only, and none show while 계획 is off', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { commitments: [imported] });
  await page.goto('/');
  await openCalendar(page);
  const { list } = await openDay(page, '2026-11-25', '11월 25일');
  await expect(list.locator('.event-meta')).toHaveText(['약속 · Google 캘린더 · 읽기 전용']);
  const row = list.getByRole('button', { name: /팀 미팅/ });
  await row.click();
  const dialog = page.getByRole('dialog', { name: '약속 보기' });
  await expect(dialog.getByRole('note')).toHaveText('Google 캘린더에서 가져온 약속은 여기서 바꾸거나 지울 수 없습니다.');
  await expect(dialog.getByRole('textbox', { name: '제목' })).toBeDisabled();
  await expect(dialog.getByRole('group', { name: '시작 시각', exact: true }).getByRole('combobox', { name: '시' })).toBeDisabled();
  await expect(dialog.getByRole('button', { name: /^(삭제|저장)$/ })).toHaveCount(0);
  await expect(dialog.getByRole('button', { name: '닫기', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(row).toBeFocused();
  expect((await plannerCommitments(page))[0].version).toBe(1);

  await openSettings(page, '확장 기능');
  await page.getByRole('switch', { name: '계획 사용 설정', exact: true }).click();
  await openCalendar(page);
  await expect(page.locator('[data-day="2026-11-25"]')).toHaveAccessibleName('11월 25일 수요일');
  const off = await openDay(page, '2026-11-25', '11월 25일');
  await expect(off.panel.getByRole('button', { name: '약속 추가' })).toHaveCount(0);
  await expect(off.panel.getByRole('button', { name: '할 일 추가' })).toBeVisible();
  await expect(off.list).toContainText('일정 없음');
});

test('설정 › 계획 lists the next 14 days of appointments and adds one, after which the hours still save', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { commitments: [club, english, appointment(0xc5, '가족 여행', at('09:00', '2026-12-14'), at('18:00', '2026-12-14'))] });
  await page.goto('/');
  await openPlanner(page);
  const section = page.locator('#planner-commitments');
  const day = (name: string) => section.getByRole('list', { name, exact: true }).getByRole('button');
  await expect(section.getByRole('list')).toHaveCount(4);
  await expect(day('11월 25일 (수)')).toHaveText(['오후 2:00–3:30 동아리 회의', '오후 7:00–8:15 영어 회화']);
  await expect(day('11월 30일 (월)')).toHaveText(['오후 7:00–8:15 영어 회화']);
  await expect(day('12월 2일 (수)')).toHaveText(['오후 7:00–8:15 영어 회화']);
  await expect(day('12월 7일 (월)')).toHaveText(['오후 7:00–8:15 영어 회화']);
  await expect(day('11월 25일 (수)').nth(1)).toHaveAccessibleName('11월 25일 (수) 오후 7:00–8:15 영어 회화, 매주 월·수');

  // A weekly appointment starts on the first chosen weekday.
  await section.getByRole('button', { name: '약속 추가', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '약속 추가' });
  await expect(dialog.getByLabel('날짜', { exact: true })).toHaveValue('2026-11-24');
  await dialog.getByRole('textbox', { name: '제목' }).fill('스터디');
  await dialog.getByRole('button', { name: '매주', exact: true }).click();
  const days = dialog.getByRole('group', { name: '반복할 요일', exact: true });
  await days.getByRole('button', { name: '화요일' }).click();
  await days.getByRole('button', { name: '목요일' }).click();
  await expect(dialog).toContainText('첫 약속은 11월 26일 (목)입니다.');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(section.getByRole('status')).toHaveText('약속을 추가했습니다.');
  expect(await plannerCommitments(page)).toContainEqual(expect.objectContaining({ title: '스터디', start_at: at('09:00', '2026-11-26'), end_at: at('10:00', '2026-11-26'), rrule: 'FREQ=WEEKLY;BYDAY=TH' }));
  await expect(day('11월 26일 (목)')).toHaveText(['오전 9:00–10:00 스터디']);
  await expect(day('12월 3일 (목)')).toHaveText(['오전 9:00–10:00 스터디']);

  // The appointment moved the hours' version; the pane read it again, so a window still saves.
  await page.getByRole('button', { name: '월요일 시간 추가', exact: true }).click();
  await page.getByRole('dialog', { name: '월요일 시간 추가', exact: true }).getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.locator('#planner-settings > .archive-feedback')).toHaveText('가용 시간을 저장했습니다.');
  expect((await plannerState(page)).availability).toMatchObject({ version: 3, rules: [{ weekday: 1, start_local: '09:00', end_local: '18:00' }] });
});

test('a new weekly appointment repeats on the weekday of the day picked until the days are chosen by hand', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openPlanner(page);
  await page.locator('#planner-commitments').getByRole('button', { name: '약속 추가', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '약속 추가' });
  const days = dialog.getByRole('group', { name: '반복할 요일', exact: true });
  const picked = () => days.locator('button[aria-pressed="true"]');
  await dialog.getByRole('textbox', { name: '제목' }).fill('자료구조 수업');
  // The day first, then 매주: the Wednesday picked, not the Tuesday the dialog opened on.
  await dialog.getByLabel('날짜', { exact: true }).fill('2026-11-25');
  await dialog.getByRole('button', { name: '매주', exact: true }).click();
  await expect(picked()).toHaveText(['수']);
  await expect(dialog.locator('.commitment-note')).toHaveCount(0);
  // Another day moves the weekday along while none was chosen.
  await dialog.getByLabel('시작 날짜', { exact: true }).fill('2026-11-27');
  await expect(picked()).toHaveText(['금']);
  // Once chosen, the days stay when the day changes.
  await days.getByRole('button', { name: '월요일' }).click();
  await dialog.getByLabel('시작 날짜', { exact: true }).fill('2026-11-25');
  await expect(picked()).toHaveText(['월', '금']);
  await expect(dialog).toContainText('첫 약속은 11월 27일 (금)입니다.');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(dialog).toBeHidden();
  expect(await plannerCommitments(page)).toContainEqual(expect.objectContaining({ title: '자료구조 수업', start_at: at('09:00', '2026-11-27'), rrule: 'FREQ=WEEKLY;BYDAY=MO,FR' }));
});

test('the dialog explains what it cannot save, shows a refusal and fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openCalendar(page);
  const { panel, list } = await openDay(page, '2026-11-27', '11월 27일');
  await panel.getByRole('button', { name: '약속 추가' }).click();
  const dialog = page.getByRole('dialog', { name: '약속 추가' });
  const box = (await dialog.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(640);
  expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);

  await dialog.getByRole('textbox', { name: '제목' }).fill('면담');
  const add = dialog.getByRole('button', { name: '추가', exact: true });
  await dialog.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시' }).selectOption('8');
  await expect(dialog.getByRole('alert')).toHaveText('끝나는 시각은 시작 시각보다 늦어야 합니다.');
  await expect(add).toBeDisabled();
  await dialog.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시' }).selectOption('11');
  await dialog.getByRole('button', { name: '매주', exact: true }).click();
  await dialog.getByRole('group', { name: '반복할 요일', exact: true }).getByRole('button', { name: '금요일' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('반복할 요일을 하나 이상 골라 주세요.');
  await dialog.getByRole('group', { name: '반복할 요일', exact: true }).getByRole('button', { name: '금요일' }).click();
  await dialog.getByLabel('끝 날짜 (선택)').fill('2026-11-20');
  await expect(dialog.getByRole('alert')).toHaveText('반복이 끝나는 날은 첫 약속 날짜보다 앞설 수 없습니다.');
  await expect(add).toBeDisabled();
  await dialog.getByLabel('끝 날짜 (선택)').fill('');
  await dialog.getByRole('button', { name: '반복 없음', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveCount(0);

  // A refusal keeps the dialog open with its reason.
  await failPlannerNext(page, 'planner_create_commitment', { code: 'validation_failed', message: '10년보다 더 전에 시작하는 약속은 만들 수 없습니다.', issues: [{ path: '/start_at', message: '10년보다 더 전에 시작하는 약속은 만들 수 없습니다.' }] });
  await add.click();
  await expect(dialog.getByRole('alert')).toHaveText('10년보다 더 전에 시작하는 약속은 만들 수 없습니다.');
  await add.click();
  await expect(dialog).toBeHidden();
  await expect(list).toContainText('오전 9:00–11:00 면담');
  expect(await plannerCommitments(page)).toEqual([expect.objectContaining({ title: '면담', start_at: at('09:00', '2026-11-27'), end_at: at('11:00', '2026-11-27'), rrule: null })]);
});

test('export adds the appointments and the planned blocks ahead while 계획 is on', async ({ page }) => {
  const todo: CalendarTodo = { id: id(0x71), title: '장학금 서류', day: '2026-11-26', time: null, memo: '', done: false, document_id: null, reminder_minutes: null };
  const finished = plannerTask({ id: id(2), title: '끝낸 일', status: 'done' });
  await mockDesktop(page, { extensions: { planner: true }, calendarTodos: [todo] });
  await mockPlanner(page, {
    tasks: [report, finished], plans: [plan([report.id, finished.id])],
    commitments: [club, { ...english, rrule: 'FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261202' }],
    blocks: [
      block(0xb1, report.id, at('09:00', '2026-11-25'), at('10:00', '2026-11-25')),
      block(0xb2, finished.id, at('11:00', '2026-11-25'), at('12:00', '2026-11-25')),
      block(0xb3, report.id, at('08:00'), at('09:00')),
    ],
  });
  await page.goto('/');
  await openCalendar(page);
  const exportButton = page.getByRole('button', { name: '내보내기' });
  await expect(exportButton).toHaveAttribute('title', '완료하지 않은 할 일, 남은 eClass 마감, 앞으로의 약속과 블록을 .ics 파일로 저장합니다.');
  await exportButton.click();
  // The club once and the weekly one on 11/25, 11/30 and 12/2 (11/23 is over); the block ahead of an open task.
  await expect(page.getByRole('region', { name: /11월 24일 화요일/ }).getByRole('status'))
    .toHaveText('할 일 1개, 약속 4개와 블록 1개를 내보냈습니다. 내보낸 파일은 Rhythm이 관리하지 않으니, 바뀐 일정은 다시 내보내 주세요.');
});

test('export with nothing to save names the planner\'s part while 계획 is on', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { commitments: [appointment(0xc6, '지난 약속', at('08:00'), at('09:00'))] });
  await page.goto('/');
  await openCalendar(page);
  await page.getByRole('button', { name: '내보내기' }).click();
  await expect(page.getByRole('alert')).toHaveText('내보낼 할 일, 마감, 약속이나 블록이 없습니다.');
});
