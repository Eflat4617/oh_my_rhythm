import { expect, test, type Locator, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerTerm, mockPlanner, plannerAvailability, plannerCaptureState, plannerClass, plannerCommitment, plannerCommitmentDraft, plannerCommitments, plannerSemesterState, plannerTerm } from './planner-fixture';
import { mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';

// 설정 › 학기 (SemesterSettings.svelte; PHASE4-PLAN §2.1, §2.2 and §2.5, C19;
// DECISIONS D38–D40): terms, the term's timetable typed in, started from the
// Cybercampus courses or read from a pasted timetable by the AI 도우미, its
// exams and make-up classes in the 약속 dialog, and the 학기 switches. Only
// the IPC boundary is mocked (planner-fixture.ts, assistant-fixture.ts). It is
// Tuesday 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(date + 'T' + time + ':00+09:00').toISOString();
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
// The AI 도우미 ready: a model, a key for DeepSeek's origin and consent for its host.
const READY: AssistantFixtureOptions = { model: 'deepseek-chat', keys: ['https://api.deepseek.com'], consent: { granted: true, host: 'api.deepseek.com' } };
const TERM_STALE = '그사이 다른 곳에서 학기가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.';
const TABLE_STALE = '그사이 다른 곳에서 시간표가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.';

// 2026-09-01 (Tue) to 2026-12-21 (Mon), with 자료구조 on Mondays and Wednesdays.
const term = plannerTerm();
const dataStructures = plannerClass(term, { id: id(0xd201), title: '자료구조', weekdays: [1, 3], start: '10:30', end: '11:45', location: '정하상관 301호', course_key: 'A1' });

async function openSemester(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '학기', exact: true })).toBeVisible();
}

const rows = (page: Page) => page.locator('#semester-timetable .timetable-row');
const termStatus = (page: Page) => page.locator('#semester-terms .archive-feedback');
const tableStatus = (page: Page) => page.locator('#semester-timetable > .archive-feedback');
async function setTime(row: Locator, label: string, hour: string, minute?: string) {
  const group = row.getByRole('group', { name: label, exact: true });
  await group.getByRole('combobox', { name: '시', exact: true }).selectOption(hour);
  if (minute) await group.getByRole('combobox', { name: '분', exact: true }).selectOption(minute);
}

test('a first term is made, then a weekly class is typed in and saved as one weekly appointment of the term', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  await mockPlanner(page, { semester: true });
  await page.goto('/');
  await navigate(page, '설정');
  // 학기 follows 계획 among the panes.
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button')).toContainText(['확장 기능', '일반', '계획', '학기', '게시판']);
  await openSemester(page);
  await expect(page.getByText('아직 학기가 없습니다.', { exact: false })).toBeVisible();
  await expect(page.locator('#semester-timetable')).toHaveCount(0);
  // Without synced Cybercampus courses no name is offered.
  await expect(page.locator('.semester-suggest')).toHaveCount(0);
  const add = page.getByRole('button', { name: '학기 추가', exact: true });
  await expect(add).toHaveAttribute('aria-disabled', 'true');

  await page.getByLabel('학기 이름', { exact: true }).fill('2026년 2학기');
  await page.getByLabel('개강일', { exact: true }).fill('2026-09-01');
  await page.getByLabel('종강일', { exact: true }).fill('2026-09-05');
  await expect(page.locator('#semester-terms').getByRole('alert')).toHaveText('학기는 7일에서 200일 사이로 정해 주세요.');
  await page.getByLabel('종강일', { exact: true }).fill('2026-12-21');
  await expect(page.locator('#semester-terms .footnote')).toHaveText('112일 · 16주');
  await add.click();
  await expect(termStatus(page)).toHaveText('‘2026년 2학기’ 학기를 만들었습니다. 이제 시간표를 넣어 주세요.');
  const [made] = (await plannerSemesterState(page)).terms;
  expect(made).toMatchObject({ title: '2026년 2학기', start_date: '2026-09-01', end_date: '2026-12-21', version: 1 });
  await expect(page.getByRole('list', { name: '학기 고르기' }).getByRole('button', { name: '2026년 2학기' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: '학기 저장', exact: true })).toHaveAttribute('aria-disabled', 'true');

  await expect(page.getByText('시간표에 수업이 없습니다.', { exact: false })).toBeVisible();
  // Without the AI 도우미 or Cybercampus courses, the table is typed in.
  await expect(page.locator('.timetable-tools button')).toHaveText(['+ 수업 추가']);
  await page.getByRole('button', { name: '+ 수업 추가', exact: true }).click();
  const row = rows(page).first();
  await expect(row.getByLabel('과목', { exact: true })).toBeFocused();
  await row.getByLabel('과목', { exact: true }).fill('자료구조');
  // A save with a row not ready says why and sends nothing.
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(row.locator('.timetable-problem')).toHaveText('요일을 하나 이상 골라 주세요.');
  expect(await calls(page, 'planner_put_timetable')).toEqual([]);
  const days = row.getByRole('group', { name: '자료구조 요일', exact: true });
  await days.getByRole('button', { name: '월요일' }).click();
  await days.getByRole('button', { name: '수요일' }).click();
  // The end keeps the 75 minutes a new row starts with.
  await setTime(row, '자료구조 시작 시각', '10', '30');
  await expect(row.getByRole('group', { name: '자료구조 끝나는 시각', exact: true }).getByRole('combobox', { name: '시', exact: true })).toHaveValue('11');
  await expect(row.getByRole('group', { name: '자료구조 끝나는 시각', exact: true }).getByRole('combobox', { name: '분', exact: true })).toHaveValue('45');
  await row.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 301호');
  await expect(row.locator('.timetable-meta')).toHaveText('첫 수업 9월 2일 (수) · 마지막 수업 12월 21일 (월) · 저장 전');
  await expect(page.locator('.timetable-foot .footnote')).toHaveText('저장하지 않은 변경이 있습니다.');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('시간표를 저장했습니다. 수업 1개가 학기 동안 매주 시간을 비워 둡니다.');
  expect(await calls(page, 'planner_put_timetable')).toEqual([{ termId: made.id, expectedVersion: 1,
    rows: [{ title: '자료구조', weekdays: [1, 3], start: '10:30', end: '11:45', location: '정하상관 301호', course_key: null }] }]);
  const [saved] = await plannerCommitments(page);
  expect(saved).toMatchObject({ kind: 'class', term_id: made.id, title: '자료구조', rrule: 'FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261221',
    start_at: at('10:30', '2026-09-02'), end_at: at('11:45', '2026-09-02'), location: '정하상관 301호', course_key: null });
  await expect(row.locator('.timetable-meta')).toHaveText('첫 수업 9월 2일 (수) · 마지막 수업 12월 21일 (월)');
  await expect(page.locator('.timetable-foot .footnote')).toHaveText('수업 1개');
  await expect(page.getByRole('button', { name: '되돌리기', exact: true })).toHaveCount(0);
});

test('a new term is offered the name of the Cybercampus term the synced courses belong to', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, cybercampusId: '20261234' });
  await mockPlanner(page, { semester: true });
  await page.goto('/');
  await openSemester(page);
  const suggestion = page.locator('.semester-suggest');
  await expect(suggestion).toContainText('사이버캠퍼스의 지금 학기: 2026년 2학기');
  await expect(page.getByLabel('학기 이름', { exact: true })).toHaveValue('');
  await suggestion.getByRole('button', { name: '이름으로 쓰기', exact: true }).click();
  await expect(page.getByLabel('학기 이름', { exact: true })).toHaveValue('2026년 2학기');
  await expect(page.getByLabel('학기 이름', { exact: true })).toBeFocused();
  await expect(suggestion).toHaveCount(0);
  expect(await calls(page, 'planner_create_term')).toEqual([]);
});

test('new term days move the last class day; a date change waits for unsaved rows, a new name keeps them', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures] });
  await page.goto('/');
  await openSemester(page);
  const row = rows(page).first();
  await expect(row.getByLabel('과목', { exact: true })).toHaveValue('자료구조');
  await expect(row.locator('.timetable-meta')).toHaveText('사이버캠퍼스 강좌 · 첫 수업 9월 2일 (수) · 마지막 수업 12월 21일 (월)');

  await row.getByLabel('과목', { exact: true }).fill('자료구조 및 실습');
  await page.getByLabel('종강일', { exact: true }).fill('2026-12-16');
  await expect(page.locator('#semester-terms').getByRole('alert')).toHaveText('시간표에 저장하지 않은 변경이 있습니다. 먼저 시간표를 저장하거나 되돌려 주세요.');
  const save = page.getByRole('button', { name: '학기 저장', exact: true });
  await expect(save).toHaveAttribute('aria-disabled', 'true');
  await page.getByRole('button', { name: '되돌리기', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('저장하지 않은 변경을 되돌렸습니다.');
  await expect(save).toHaveAttribute('aria-disabled', 'false');
  await save.click();
  await expect(termStatus(page)).toHaveText('학기를 저장했습니다. 수업 1개를 새 학기 날짜에 맞췄습니다.');
  await expect(row.locator('.timetable-meta')).toHaveText('사이버캠퍼스 강좌 · 첫 수업 9월 2일 (수) · 마지막 수업 12월 16일 (수)');
  expect(await calls(page, 'planner_update_term')).toEqual([{ id: term.id, patch: { end_date: '2026-12-16' }, expectedVersion: 1 }]);
  expect((await plannerCommitments(page))[0]).toMatchObject({ rrule: 'FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261216', version: 2 });

  // A later first day moves the first class too.
  await page.getByLabel('개강일', { exact: true }).fill('2026-09-08');
  await save.click();
  await expect(row.locator('.timetable-meta')).toHaveText('사이버캠퍼스 강좌 · 첫 수업 9월 9일 (수) · 마지막 수업 12월 16일 (수)');
  expect((await plannerCommitments(page))[0]).toMatchObject({ start_at: at('10:30', '2026-09-09'), version: 3 });

  // A new name moves no class: the table's edits stay and save against the term's new version.
  await row.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 302호');
  await page.getByLabel('학기 이름', { exact: true }).fill('2026년 가을학기');
  await save.click();
  await expect(termStatus(page)).toHaveText('학기를 저장했습니다.');
  await expect(page.getByRole('list', { name: '학기 고르기' }).getByRole('button', { name: '2026년 가을학기' })).toBeVisible();
  await expect(row.getByLabel('장소 (선택)', { exact: true })).toHaveValue('정하상관 302호');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('시간표를 저장했습니다. 수업 1개가 학기 동안 매주 시간을 비워 둡니다.');
  expect((await calls(page, 'planner_put_timetable')).map((call: any) => call.expectedVersion)).toEqual([4]);
  expect((await plannerCommitments(page))[0]).toMatchObject({ location: '정하상관 302호', course_key: 'A1', version: 4 });
});

test('a term or timetable changed elsewhere is read again (412), and a term is deleted with its classes after asking', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures, plannerCommitment({ id: id(0xd202), title: '자료구조', kind: 'exam', term_id: term.id, start_at: at('10:00', '2026-12-14'), end_at: at('12:00', '2026-12-14') })] });
  await page.goto('/');
  await openSemester(page);
  const row = rows(page).first();

  await row.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 302호');
  await changePlannerTerm(page, term.id, {});
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(page.locator('#semester-timetable').getByRole('alert')).toHaveText(TABLE_STALE);
  await expect(row.getByLabel('장소 (선택)', { exact: true })).toHaveValue('정하상관 301호');
  expect((await plannerCommitments(page)).find((item) => item.id === dataStructures.id)).toMatchObject({ location: '정하상관 301호', version: 1 });

  await page.getByLabel('학기 이름', { exact: true }).fill('2학기');
  await changePlannerTerm(page, term.id, { title: '2026학년도 2학기' });
  await page.getByRole('button', { name: '학기 저장', exact: true }).click();
  await expect(page.locator('#semester-terms').getByRole('alert')).toHaveText(TERM_STALE);
  await expect(page.getByLabel('학기 이름', { exact: true })).toHaveValue('2026학년도 2학기');

  await answerDialogs(page, 'cancel', 'ok');
  await page.getByRole('button', { name: '학기 삭제', exact: true }).click();
  expect((await plannerSemesterState(page)).terms).toHaveLength(1);
  await page.getByRole('button', { name: '학기 삭제', exact: true }).click();
  await expect(termStatus(page)).toHaveText('‘2026학년도 2학기’ 학기를 삭제했습니다.');
  expect(await dialogMessages(page)).toEqual(Array(2).fill('‘2026학년도 2학기’ 학기를 삭제할까요? 이 학기의 수업과 시험 2개도 모두 삭제됩니다.'));
  expect((await plannerSemesterState(page)).terms).toEqual([]);
  expect(await plannerCommitments(page)).toEqual([]);
  await expect(page.getByText('아직 학기가 없습니다.', { exact: false })).toBeVisible();
  await expect(page.getByLabel('학기 이름', { exact: true })).toBeFocused();
});

test('Cybercampus courses start rows, a pasted timetable read by the AI 도우미 fills weekly ones, and the rest is listed', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h', cybercampusId: '20261234' });
  await mockAssistant(page, READY);
  await mockPlanner(page, { semester: true, terms: [term], captures: [{
    drafts: [
      plannerCommitmentDraft({ title: '운영체제', date: '2026-11-24', rrule: 'FREQ=WEEKLY;BYDAY=TU,TH', start_at: at('13:30', '2026-11-24'), end_at: at('14:45', '2026-11-24'), notes: ['repeats_weekly'] }),
      plannerCommitmentDraft({ title: '중간 발표', date: '2026-11-27', start_at: at('15:00', '2026-11-27'), end_at: at('16:00', '2026-11-27') }),
    ],
    leftover: '조교 면담 (시간 미정)',
  }] });
  await page.goto('/');
  await openSemester(page);

  await page.getByRole('button', { name: '사이버캠퍼스 강좌 1개로 줄 만들기', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('사이버캠퍼스 강좌 1개로 줄을 만들었습니다. 요일과 시각을 넣은 뒤 시간표를 저장해 주세요.');
  await expect(page.getByRole('button', { name: /사이버캠퍼스 강좌/ })).toHaveCount(0);
  const course = rows(page).first();
  await expect(course.getByLabel('과목', { exact: true })).toHaveValue('자료구조실습');
  await expect(course.getByRole('group', { name: '자료구조실습 요일', exact: true }).getByRole('button', { name: '월요일' })).toBeFocused();
  await expect(course.getByRole('group', { name: '자료구조실습 시작 시각', exact: true }).getByRole('combobox', { name: '시', exact: true })).toHaveValue('');

  await page.getByRole('button', { name: '글로 붙여 넣기', exact: true }).click();
  const panel = page.getByRole('region', { name: '글로 붙여 넣기', exact: true });
  await panel.getByRole('textbox', { name: '시간표 글', exact: true }).fill('운영체제 화목 13:30-14:45, 중간 발표 11/27 3시, 조교 면담');
  await panel.getByRole('button', { name: '읽기', exact: true }).click();
  await expect(panel.locator('.capture-status')).toHaveText('수업 1개를 시간표에 넣었습니다. 확인한 뒤 시간표를 저장해 주세요.');
  await expect(panel.getByRole('heading', { name: '표에 넣지 않은 것' })).toBeFocused();
  await expect(panel.getByRole('list', { name: '표에 넣지 않은 것' })).toHaveText('중간 발표매주 반복하는 수업으로 읽지 못했습니다. 보강이나 시험이면 아래 시험과 보강에서 넣어 주세요.');
  await expect(panel.locator('.capture-leftover-text')).toHaveText('조교 면담 (시간 미정)');
  expect((await plannerCaptureState(page)).map((read) => [read.command, read.outcome])).toEqual([['planner_parse_commitments', 'answered']]);
  const read = rows(page).nth(1);
  await expect(read.getByLabel('과목', { exact: true })).toHaveValue('운영체제');
  await expect(read.getByRole('group', { name: '운영체제 요일', exact: true }).getByRole('button', { pressed: true })).toHaveText(['화', '목']);
  await expect(read.locator('.timetable-meta')).toHaveText('첫 수업 9월 1일 (화) · 마지막 수업 12월 17일 (목) · 저장 전');
  expect(await calls(page, 'planner_put_timetable')).toEqual([]);

  // The course row still needs its days and times.
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(course.locator('.timetable-problem')).toHaveText('요일을 하나 이상 골라 주세요.');
  await course.getByRole('group', { name: '자료구조실습 요일', exact: true }).getByRole('button', { name: '금요일' }).click();
  await expect(course.locator('.timetable-problem')).toHaveText('시작과 끝 시각을 정해 주세요.');
  await setTime(course, '자료구조실습 시작 시각', '15');
  await setTime(course, '자료구조실습 끝나는 시각', '18');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('시간표를 저장했습니다. 수업 2개가 학기 동안 매주 시간을 비워 둡니다.');
  expect((await calls(page, 'planner_put_timetable'))[0].rows).toEqual([
    { title: '자료구조실습', weekdays: [5], start: '15:00', end: '18:00', location: null, course_key: 'A1' },
    { title: '운영체제', weekdays: [2, 4], start: '13:30', end: '14:45', location: null, course_key: null },
  ]);
  // Closing the panel gives the focus back to its button.
  await panel.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(page.getByRole('button', { name: '글로 붙여 넣기', exact: true })).toBeFocused();
});

// Two synced courses: 자료구조실습's card states its meeting, 확률과통계's states none (B22).
const meetingCourses = [
  { course_key: 'A1', name: '자료구조실습', year: 2026, term: '3', meeting: { weekdays: [1, 3], start: '10:30', end: '11:45' } },
  { course_key: 'A2', name: '확률과통계', year: 2026, term: '3', meeting: null },
];

test('a Cybercampus course whose card states its meeting fills the row\'s weekdays and times, and one without is left to fill in', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h', cybercampusId: '20261234', cybercampusCourses: meetingCourses });
  await mockPlanner(page, { semester: true, terms: [term] });
  await page.goto('/');
  await openSemester(page);

  await page.getByRole('button', { name: '사이버캠퍼스 강좌 2개로 줄 만들기', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('사이버캠퍼스 강좌 2개로 줄을 만들었습니다. 사이버캠퍼스에 적힌 요일과 시각을 확인하고, 시간이 없는 1개는 요일과 시각을 넣은 뒤 시간표를 저장해 주세요.');
  const timed = rows(page).first();
  await expect(timed.getByLabel('과목', { exact: true })).toHaveValue('자료구조실습');
  await expect(timed.getByRole('group', { name: '자료구조실습 요일', exact: true }).getByRole('button', { pressed: true })).toHaveText(['월', '수']);
  for (const [label, hour, minute] of [['자료구조실습 시작 시각', '10', '30'], ['자료구조실습 끝나는 시각', '11', '45']]) {
    const field = timed.getByRole('group', { name: label, exact: true });
    await expect(field.getByRole('combobox', { name: '시', exact: true })).toHaveValue(hour);
    await expect(field.getByRole('combobox', { name: '분', exact: true })).toHaveValue(minute);
  }
  await expect(timed.locator('.timetable-meta')).toHaveText('사이버캠퍼스 강좌 · 첫 수업 9월 2일 (수) · 마지막 수업 12월 21일 (월) · 저장 전');
  // The focus goes to the row still to fill in.
  const untimed = rows(page).nth(1);
  const untimedDays = untimed.getByRole('group', { name: '확률과통계 요일', exact: true });
  await expect(untimedDays.getByRole('button', { name: '월요일' })).toBeFocused();
  await expect(untimedDays.getByRole('button', { pressed: true })).toHaveCount(0);
  await expect(untimed.getByRole('group', { name: '확률과통계 시작 시각', exact: true }).getByRole('combobox', { name: '시', exact: true })).toHaveValue('');

  // Saving asks only the course without a time for one.
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(untimed.locator('.timetable-problem')).toHaveText('요일을 하나 이상 골라 주세요.');
  await expect(timed.locator('.timetable-problem')).toHaveCount(0);
  expect(await calls(page, 'planner_put_timetable')).toEqual([]);
  await untimedDays.getByRole('button', { name: '목요일' }).click();
  await setTime(untimed, '확률과통계 시작 시각', '15');
  await setTime(untimed, '확률과통계 끝나는 시각', '17', '45');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('시간표를 저장했습니다. 수업 2개가 학기 동안 매주 시간을 비워 둡니다.');
  expect((await calls(page, 'planner_put_timetable'))[0].rows).toEqual([
    { title: '자료구조실습', weekdays: [1, 3], start: '10:30', end: '11:45', location: null, course_key: 'A1' },
    { title: '확률과통계', weekdays: [4], start: '15:00', end: '17:45', location: null, course_key: 'A2' },
  ]);
});

test('outside Korea\'s time zone a course card\'s meeting, in Korean time, is not filled in', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h', cybercampusId: '20261234', cybercampusCourses: meetingCourses.slice(0, 1) });
  await mockPlanner(page, { semester: true, terms: [term], availability: plannerAvailability({ time_zone: 'America/New_York' }) });
  await page.goto('/');
  await openSemester(page);
  await page.getByRole('button', { name: '사이버캠퍼스 강좌 1개로 줄 만들기', exact: true }).click();
  await expect(tableStatus(page)).toHaveText('사이버캠퍼스 강좌 1개로 줄을 만들었습니다. 가용 시간의 시간대가 한국이 아니어서 사이버캠퍼스의 수업 시간(한국 시간)은 채우지 않았습니다. 요일과 시각을 넣은 뒤 시간표를 저장해 주세요.');
  const course = rows(page).first();
  await expect(course.getByRole('group', { name: '자료구조실습 요일', exact: true }).getByRole('button', { pressed: true })).toHaveCount(0);
  await expect(course.getByRole('group', { name: '자료구조실습 시작 시각', exact: true }).getByRole('combobox', { name: '시', exact: true })).toHaveValue('');
});

test('without the AI 도우미 there is no pasting', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term] });
  await page.goto('/');
  await openSemester(page);
  await expect(page.getByRole('button', { name: '+ 수업 추가', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: '글로 붙여 넣기', exact: true })).toHaveCount(0);
});

test('with the AI 도우미 on but no key, 글로 붙여 넣기 explains what is missing instead of a field', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page, { model: 'deepseek-chat' });
  await mockPlanner(page, { semester: true, terms: [term] });
  await page.goto('/');
  await openSemester(page);
  await page.getByRole('button', { name: '글로 붙여 넣기', exact: true }).click();
  const panel = page.getByRole('region', { name: '글로 붙여 넣기', exact: true });
  await expect(panel.getByText('AI 도우미를 아직 쓸 수 없습니다.')).toBeVisible();
  await expect(panel.getByText('수업 추가로 직접 넣을 수 있습니다.', { exact: false })).toBeVisible();
  await expect(panel.getByRole('textbox')).toHaveCount(0);
  await panel.getByRole('button', { name: 'AI 도우미 설정 열기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 2, name: 'AI 도우미', exact: true })).toBeVisible();
});

test('exams and make-up classes go through the 약속 dialog with their kind and term, and the calendar names the kinds', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures] });
  await page.goto('/');
  await openSemester(page);
  await expect(page.getByText('이 학기에 넣은 시험이나 보강이 없습니다.')).toBeVisible();

  await page.getByRole('button', { name: '+ 시험 추가', exact: true }).click();
  let dialog = page.getByRole('dialog', { name: '시험 추가' });
  await expect(dialog.getByRole('group', { name: '종류' }).getByRole('button', { name: '시험' })).toHaveAttribute('aria-pressed', 'true');
  await expect(dialog.getByLabel('학기', { exact: true })).toHaveValue(term.id);
  await expect(dialog.getByRole('group', { name: '반복' })).toHaveCount(0);
  await dialog.getByLabel('과목', { exact: true }).fill('자료구조');
  await dialog.getByLabel('날짜', { exact: true }).fill('2026-12-14');
  await setTime(dialog, '시작 시각', '10');
  await setTime(dialog, '끝나는 시각', '12');
  await dialog.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 301호');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(page.locator('#semester-exams .archive-feedback')).toHaveText('시험을 추가했습니다.');
  const created = (await calls(page, 'planner_create_commitment'))[0].commitment;
  // The title names a course of the term's timetable: its Cybercampus key follows.
  expect(created).toEqual({ title: '자료구조', start_at: at('10:00', '2026-12-14'), end_at: at('12:00', '2026-12-14'), time_zone: 'Asia/Seoul',
    kind: 'exam', term_id: term.id, course_key: 'A1', location: '정하상관 301호' });

  await page.getByRole('button', { name: '+ 보강 추가', exact: true }).click();
  dialog = page.getByRole('dialog', { name: '수업 추가' });
  await expect(dialog.getByText('매주 듣는 수업은 설정 › 학기의 시간표에 넣습니다.', { exact: false })).toBeVisible();
  await expect(dialog.getByRole('group', { name: '반복' })).toHaveCount(0);
  await dialog.getByLabel('과목', { exact: true }).fill('자료구조');
  await dialog.getByLabel('날짜', { exact: true }).fill('2026-11-28');
  await setTime(dialog, '시작 시각', '10');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(page.locator('#semester-exams .archive-feedback')).toHaveText('수업을 추가했습니다.');
  const list = page.locator('#semester-exams .chip-row');
  await expect(list.locator('.row-label')).toHaveText('시험 1개 · 보강 1개');
  await expect(list.getByRole('button')).toHaveText(['보강 11월 28일 (토) 10:00–11:00 자료구조', '시험 12월 14일 (월) 10:00–12:00 자료구조']);

  // The calendar names classes and exams by kind.
  await navigate(page, '캘린더');
  await expect(page.locator('[data-day="2026-11-28"]')).toHaveAccessibleName('11월 28일 토요일, 수업 1개');
  await expect(page.locator('[data-day="2026-11-30"]')).toHaveAccessibleName('11월 30일 월요일, 수업 1개');
  await page.locator('[data-day="2026-11-25"]').click();
  const event = page.locator('.event-commitment').filter({ hasText: '자료구조' });
  await expect(event.locator('.event-meta')).toContainText('수업 · 정하상관 301호 · 매주');
  // A timetable class keeps its times here: only its name and place change.
  await event.click();
  dialog = page.getByRole('dialog', { name: '수업 고치기' });
  await expect(dialog.getByText('시간표의 수업입니다', { exact: false })).toBeVisible();
  await expect(dialog.getByRole('group', { name: '종류' }).getByRole('button', { name: '수업' })).toBeDisabled();
  await expect(dialog.getByRole('group', { name: '시작 시각', exact: true }).getByRole('combobox', { name: '시' })).toBeDisabled();
  await expect(dialog.getByLabel('학기', { exact: true })).toBeDisabled();
  await dialog.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 302호');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(page.locator('.calendar-feedback')).toHaveText('수업을 고쳤습니다.');
  expect((await calls(page, 'planner_update_commitment')).map((call: any) => call.patch)).toEqual([{ location: '정하상관 302호' }]);

  // A class needs a term; an appointment names none.
  await page.getByRole('button', { name: '약속 추가', exact: true }).click();
  // The dialog's name follows the kind picked.
  dialog = page.getByRole('dialog');
  await expect(dialog).toHaveAccessibleName('약속 추가');
  await expect(dialog.getByLabel('학기', { exact: true })).toHaveCount(0);
  await dialog.getByRole('group', { name: '종류' }).getByRole('button', { name: '시험' }).click();
  await expect(dialog.getByRole('heading', { name: '시험 추가' })).toBeVisible();
  await expect(dialog.getByLabel('학기', { exact: true })).toHaveValue(term.id);
  await dialog.getByRole('group', { name: '종류' }).getByRole('button', { name: '약속' }).click();
  await expect(dialog.getByLabel('학기', { exact: true })).toHaveCount(0);
  await expect(dialog.getByRole('group', { name: '반복' })).toBeVisible();
  await dialog.getByRole('button', { name: '취소', exact: true }).click();
});

test('the 약속 dialog shows no kinds while 학기 is off, and a class without terms asks for one first', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: false, commitments: [plannerCommitment({ title: '동아리 회의' })] });
  await page.goto('/');
  await navigate(page, '캘린더');
  await page.getByRole('button', { name: '약속 추가', exact: true }).click();
  let dialog = page.getByRole('dialog', { name: '약속 추가' });
  await expect(dialog.getByRole('group', { name: '종류' })).toHaveCount(0);
  await expect(dialog.getByLabel('장소 (선택)', { exact: true })).toHaveCount(0);
  await dialog.getByRole('button', { name: '취소', exact: true }).click();

  // 학기 on without a term.
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '확장 기능', exact: true }).click();
  await page.getByRole('switch', { name: '학기 사용 설정' }).click();
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true })).toBeVisible();
  await navigate(page, '캘린더');
  await page.getByRole('button', { name: '약속 추가', exact: true }).click();
  dialog = page.getByRole('dialog');
  await dialog.getByRole('group', { name: '종류' }).getByRole('button', { name: '수업' }).click();
  await expect(dialog).toHaveAccessibleName('수업 추가');
  await dialog.getByLabel('과목', { exact: true }).fill('보강');
  await expect(dialog.getByRole('alert')).toHaveText('수업을 넣으려면 설정 › 학기에서 학기를 먼저 만들어 주세요.');
  await expect(dialog.getByRole('button', { name: '추가', exact: true })).toBeDisabled();
});

test('the switches save one at a time over the stored three, and writes say why while 계획 is off', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term] });
  await page.goto('/');
  await openSemester(page);
  const overload = page.getByRole('switch', { name: '과부하 주 알림' });
  await expect(page.getByRole('switch', { name: '캘린더에 학기 보기' })).toHaveAttribute('aria-checked', 'true');
  await expect(page.getByRole('switch', { name: '시험 준비' })).toHaveAttribute('aria-checked', 'true');
  await expect(overload).toHaveAttribute('aria-checked', 'false');
  await overload.click();
  await expect(overload).toHaveAttribute('aria-checked', 'true');
  expect((await plannerSemesterState(page)).settings).toEqual({ calendar_view: true, exam_prep: true, overload_alerts: true });
  expect(await calls(page, 'planner_save_semester_settings')).toEqual([{ settings: { calendar_view: true, exam_prep: true, overload_alerts: true } }]);

  // 계획 off: the pane stays with 학기, says writes wait for 계획, and a write is refused in its words.
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '확장 기능', exact: true }).click();
  await page.getByRole('switch', { name: '계획 사용 설정' }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.getByRole('note').filter({ hasText: '계획 확장 기능이 꺼져 있어 학기와 시간표를 바꿀 수 없습니다.' })).toBeVisible();
  await page.getByRole('switch', { name: '시험 준비' }).click();
  await expect(page.locator('#semester-switches').getByRole('alert')).toHaveText('계획 확장 기능이 꺼져 있습니다.');
  await expect(page.getByRole('switch', { name: '시험 준비' })).toHaveAttribute('aria-checked', 'true');

  // 학기 off: its pane goes.
  await page.getByRole('button', { name: '확장 기능 설정 열기', exact: true }).click();
  await page.getByRole('switch', { name: '학기 사용 설정' }).click();
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true })).toHaveCount(0);
  expect((await plannerSemesterState(page)).semester).toBe(false);
});

test('at 640 px the pane and the 시험 dialog fit without scrolling sideways', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 900 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures,
    plannerCommitment({ id: id(0xd202), title: '자료구조', kind: 'exam', term_id: term.id, start_at: at('10:00', '2026-12-14'), end_at: at('12:00', '2026-12-14') })] });
  await page.goto('/');
  await openSemester(page);
  await expect(rows(page)).toHaveCount(1);
  const overflow = () => page.evaluate(() => {
    const pane = document.querySelector('.settings-pane')!;
    return { page: document.documentElement.scrollWidth - document.documentElement.clientWidth, pane: pane.scrollWidth - pane.clientWidth };
  });
  expect(await overflow()).toEqual({ page: 0, pane: 0 });
  for (const name of ['시간표 저장', '+ 시험 추가', '+ 보강 추가']) {
    const box = await page.getByRole('button', { name, exact: true }).boundingBox();
    expect(box && box.x + box.width).toBeLessThanOrEqual(640);
  }
  await page.getByRole('button', { name: '+ 수업 추가', exact: true }).click();
  expect(await overflow()).toEqual({ page: 0, pane: 0 });
  await page.getByRole('button', { name: '+ 시험 추가', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '시험 추가' });
  await expect(dialog).toBeVisible();
  expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  await dialog.getByRole('button', { name: '취소', exact: true }).click();
});
