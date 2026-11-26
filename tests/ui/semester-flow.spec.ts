import { expect, test, type Page } from '@playwright/test';
import { dialogMessages, mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerAvailability, plannerCommitments, plannerIntakeState, plannerNoticeReads, plannerPlanState, plannerSemesterState, plannerState } from './planner-fixture';
import { mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';
import { campusState, mockCampus } from './campus-fixture';

// Phase 4 end to end over mocked IPC (PHASE4-PLAN Z3): the academic calendar
// received in 설정 › 생활 정보 offers the term's first day, the term and its
// timetable are typed in, an exam is added and prepared (시험 준비 → 일정안 →
// 승인 → 오늘), the calendar's 학기 view counts the exam in its week and the
// month shows the class, and a public notice's 계획 세우기 is read by the AI
// 도우미 into a session that links back to the notice. The same flow over the
// real backend (classes kept clear, the week counted by hand, a restore) is
// src-tauri/src/planner/term_flow_tests.rs; in the real window,
// scripts/real-app-check.mjs --scenario phase4. Nothing reaches the
// school or a provider. It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(date + 'T' + time + ':00+09:00').toISOString();
const READY: AssistantFixtureOptions = { model: 'deepseek-chat', keys: ['https://api.deepseek.com'], consent: { granted: true, host: 'api.deepseek.com' } };
const everyDay = plannerAvailability({ rules: [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '09:00', end_local: '22:00', kind: 'work' as const })) });
// Notice 1's dates as Rhythm found them; the AI picks 신청 마감 (ordinal 1).
const deadlineOf = { document_id: 1, title: '한국어 공지 01', kind: 'deadline' as const };
const noticeDates = [
  { ...deadlineOf, ordinal: 0, day: '2026-11-20', time: null, label: '1차 신청 마감' },
  { ...deadlineOf, ordinal: 1, day: '2026-11-28', time: '18:00', label: '신청 마감' },
];

const panes = (page: Page) => page.getByRole('navigation', { name: '설정 항목', exact: true });
async function openPane(page: Page, name: string) {
  await navigate(page, '설정');
  await panes(page).getByRole('button', { name, exact: true }).click();
}

test('a term from the academic calendar runs through its timetable, an exam prepared and approved, the 학기 view and a notice read', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h', noticeDates });
  await mockAssistant(page, READY);
  await mockPlanner(page, { semester: true, availability: everyDay, noticeReads: [{ summary: '교내 SW 공모전 참가 신청 안내입니다.', requirements: ['재학생만 참가'], deliverables: ['참가 신청서'], deadline: 1 }] });
  await mockCampus(page, { pages: { 2026: { events: [['2026-09-01', '2026-09-01', '개강'], ['2026-12-15', '2026-12-21', '학기말시험']], offered: [2027, 2026] } } });
  await page.goto('/');

  // 설정 › 생활 정보: 받기 for this academic year.
  await openPane(page, '생활 정보');
  await expect(page.getByText('아직 받은 학사 일정이 없습니다. 학년도를 고르고 받기를 누르세요.')).toBeVisible();
  await page.getByRole('button', { name: '받기', exact: true }).click();
  await expect(page.locator('#campus-calendar .archive-feedback')).toHaveText('2026학년도 학사 일정 2개를 받았습니다.');
  expect(await calls(page, 'campus_fetch_calendar')).toEqual([{ year: 2026 }]);

  // 설정 › 학기: the 개강 row is offered as the first day; the term is added from it.
  await panes(page).getByRole('button', { name: '학기', exact: true }).click();
  await page.getByRole('button', { name: '9월 1일 화요일을 개강일로 쓰기', exact: true }).click();
  await expect(page.getByLabel('개강일', { exact: true })).toHaveValue('2026-09-01');
  await page.getByLabel('학기 이름', { exact: true }).fill('2026년 2학기');
  await page.getByLabel('종강일', { exact: true }).fill('2026-12-21');
  await page.getByRole('button', { name: '학기 추가', exact: true }).click();
  await expect(page.locator('#semester-terms .archive-feedback')).toHaveText('‘2026년 2학기’ 학기를 만들었습니다. 이제 시간표를 넣어 주세요.');
  const [term] = (await plannerSemesterState(page)).terms;
  expect(term).toMatchObject({ title: '2026년 2학기', start_date: '2026-09-01', end_date: '2026-12-21' });

  // The timetable typed in: 자료구조 on Mondays and Wednesdays, 10:30–11:45.
  await page.getByRole('button', { name: '+ 수업 추가', exact: true }).click();
  const row = page.locator('#semester-timetable .timetable-row').first();
  await row.getByLabel('과목', { exact: true }).fill('자료구조');
  const days = row.getByRole('group', { name: '자료구조 요일', exact: true });
  await days.getByRole('button', { name: '월요일' }).click();
  await days.getByRole('button', { name: '수요일' }).click();
  const start = row.getByRole('group', { name: '자료구조 시작 시각', exact: true });
  await start.getByRole('combobox', { name: '시', exact: true }).selectOption('10');
  await start.getByRole('combobox', { name: '분', exact: true }).selectOption('30');
  await row.getByLabel('장소 (선택)', { exact: true }).fill('정하상관 301호');
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(page.locator('#semester-timetable > .archive-feedback')).toHaveText('시간표를 저장했습니다. 수업 1개가 학기 동안 매주 시간을 비워 둡니다.');
  const [lecture] = await plannerCommitments(page);
  expect(lecture).toMatchObject({ kind: 'class', term_id: term.id, title: '자료구조', rrule: 'FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261221', start_at: at('10:30', '2026-09-02'), end_at: at('11:45', '2026-09-02') });

  // An exam through the 시험 추가 dialog.
  await page.getByRole('button', { name: '+ 시험 추가', exact: true }).click();
  const add = page.getByRole('dialog', { name: '시험 추가', exact: true });
  await add.getByLabel('과목', { exact: true }).fill('운영체제');
  await add.getByLabel('날짜', { exact: true }).fill('2026-12-03');
  await add.getByRole('group', { name: '시작 시각', exact: true }).getByRole('combobox', { name: '시', exact: true }).selectOption('10');
  await add.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시', exact: true }).selectOption('12');
  await add.getByRole('button', { name: '추가', exact: true }).click();
  await expect(add).toHaveCount(0);
  await expect(page.locator('#semester-exams .archive-feedback')).toHaveText('시험을 추가했습니다.');
  const exam = (await plannerCommitments(page)).find((item: any) => item.kind === 'exam')!;
  expect(exam).toMatchObject({ title: '운영체제', term_id: term.id, start_at: at('10:00', '2026-12-03'), end_at: at('12:00', '2026-12-03') });

  // 시험 준비 → 공부 시간 → 시작일 → 일정안 → 승인 → 오늘.
  await page.getByRole('button', { name: '시험 준비', exact: true }).click();
  const prep = page.getByRole('dialog', { name: '시험 준비', exact: true });
  await expect(prep.getByRole('checkbox', { name: '운영체제' })).toBeChecked();
  await prep.getByRole('button', { name: '다음 · 시험 1개', exact: true }).click();
  await prep.getByRole('group', { name: '운영체제 공부 시간' }).getByRole('button', { name: '3시간' }).click();
  await prep.getByRole('button', { name: '다음', exact: true }).click();
  await expect(prep.getByLabel('공부 시작일')).toHaveValue('2026-11-24');
  await prep.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(prep.getByRole('heading', { level: 3, name: '일정안을 골라 주세요' })).toBeFocused();
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([{ request: { exams: [{ exam_id: exam.id, study_minutes: 180, template_id: null }], start_date: '2026-11-24' } }]);
  await prep.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(prep.getByRole('heading', { level: 3, name: '일정을 확정했습니다' })).toBeFocused();
  const { tasks } = await plannerState(page);
  expect(tasks.map((task) => task.title)).toEqual(['운영체제 개념 정리', '운영체제 문제 풀이', '운영체제 최종 복습']);
  const { blocks } = await plannerPlanState(page);
  expect(blocks.length).toBeGreaterThan(0);
  expect(blocks.every((block) => block.end_at <= exam.start_at)).toBe(true);
  await prep.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(prep).toHaveCount(0);
  const today = page.getByRole('region', { name: '오늘의 블록', exact: true }).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
  await expect(today.first().locator('.event-title')).toContainText('운영체제 개념 정리');

  // 캘린더 › 학기: the exam counts in its week (14주차), which offers 시험 준비 again.
  await navigate(page, '캘린더');
  await page.locator('#calendar-view-term').click();
  await expect(page.getByRole('heading', { level: 2, name: '2026년 2학기', exact: true })).toBeVisible();
  const examWeek = page.locator('#term-week-2026-11-30');
  await expect(examWeek).toContainText('14주차');
  await expect(examWeek).toContainText('시험 1개');
  await expect(page.getByRole('list', { name: '14주차 시험 준비' }).getByRole('button', { name: '운영체제 시험 준비' })).toBeVisible();
  // The month: Wednesday's class.
  await page.locator('#calendar-view-month').click();
  await page.getByRole('button', { name: /^11월 25일 수요일/ }).click();
  await expect(page.locator('.calendar-detail, main').getByText('자료구조', { exact: true }).first()).toBeVisible();
  await expect(page.locator('main')).toContainText('수업');

  // A public notice's 계획 세우기: the AI 도우미 reads it, and the session links back to it.
  await page.getByRole('button', { name: '받은 소식', exact: true }).click();
  await page.locator('#notice-1').click();
  await page.getByRole('button', { name: '이 공지로 계획 세우기', exact: true }).click();
  const flow = page.getByRole('dialog', { name: '계획 세우기', exact: true });
  await expect(flow.getByRole('heading', { name: '무엇을 계획할까요?' })).toBeFocused();
  await expect(flow.getByRole('region', { name: 'AI가 공지를 읽고 칸을 채웠습니다' })).toContainText('교내 SW 공모전 참가 신청 안내입니다.');
  await expect(flow.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('한국어 공지 01');
  await expect(flow.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-28');
  await flow.getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const [session] = (await plannerIntakeState(page)).sessions;
  expect(session).toMatchObject({ origin: { kind: 'notice', reference: ['computing-updates', '551681'] }, input: { title: '한국어 공지 01', due_at: at('18:00', '2026-11-28') } });
  expect((await plannerNoticeReads(page)).map((read) => read.outcome)).toEqual(['answered']);

  // Nothing was asked of the school but the one 받기, and no native dialog opened.
  expect((await campusState(page)).years).toEqual([2026]);
  expect(await calls(page, 'campus_fetch_calendar')).toHaveLength(1);
  expect(await dialogMessages(page)).toEqual([]);
});
