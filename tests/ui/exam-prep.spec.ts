import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerAvailability, plannerCommitment, plannerIntakeState, plannerPlanState, plannerState, plannerTemplate, plannerTerm, prepareExamsElsewhere } from './planner-fixture';

// 시험 준비 (ExamPrepFlow.svelte; PHASE4-PLAN §2.5, C20; DECISIONS D43): from
// the exam list of 설정 › 학기, exams are picked, given study time and steps
// and a first day of study; 할 일 만들기 makes each exam's goal and tasks in
// one write (planner_prepare_exam_reviews), and the plan request it answers
// with goes unchanged to planner_create_plan, the candidates and the approval.
// Only the IPC boundary is mocked (planner-fixture.ts). It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(date + 'T' + time + ':00+09:00').toISOString();
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

const term = plannerTerm();
const exam = (n: number, title: string, date: string, start: string, end: string, location: string | null = null) => plannerCommitment({
  id: id(n), title, start_at: at(start, date), end_at: at(end, date), kind: 'exam', term_id: term.id, location,
});
// Thursday 2026-12-03 and Tuesday 2026-12-08; a past one (11-20) cannot be prepared.
const dataStructures = exam(0xd401, '자료구조', '2026-12-03', '10:00', '12:00', '정하상관 301호');
const systems = exam(0xd402, '운영체제', '2026-12-08', '13:00', '15:00');
const midterm = exam(0xd403, '선형대수', '2026-11-20', '10:00', '11:00');
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });

const flow = (page: Page) => page.getByRole('dialog', { name: '시험 준비', exact: true });
const heading = (page: Page, name: string) => flow(page).getByRole('heading', { level: 3, name, exact: true });

async function openExamPrep(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await page.getByRole('button', { name: '시험 준비', exact: true }).click();
  await expect(heading(page, '준비할 시험을 골라 주세요')).toBeFocused();
}

test('two exams are prepared in one write, planned over the study days and approved, and 오늘 shows the first block', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [midterm, dataStructures, systems], availability: weekdays });
  await page.goto('/');
  await openExamPrep(page);
  const dialog = flow(page);

  // 시험: the term's exams not started yet; nothing is picked for the person.
  const picks = dialog.getByRole('group', { name: '2026년 2학기 시험' }).getByRole('checkbox');
  await expect(picks).toHaveCount(2);
  await expect(dialog.getByRole('checkbox', { name: '자료구조 12월 3일 (목) 오전 10:00–오후 12:00 · 정하상관 301호' })).not.toBeChecked();
  await expect(dialog.getByText('이미 시작한 시험 1개는 준비할 수 없어 뺐습니다.')).toBeVisible();
  const next = dialog.getByRole('button', { name: '다음', exact: false });
  await expect(next).toBeDisabled();
  await dialog.getByRole('checkbox', { name: '자료구조' }).check();
  await dialog.getByRole('checkbox', { name: '운영체제' }).check();
  await expect(next).toHaveText('다음 · 시험 2개');
  await next.click();

  // 공부 시간: no time is filled in; each exam's is chosen, and its split over the steps shows.
  await expect(heading(page, '공부 시간을 정해 주세요')).toBeFocused();
  const first = dialog.getByRole('group', { name: '자료구조 · 12월 3일 (목)', exact: true });
  const second = dialog.getByRole('group', { name: '운영체제 · 12월 8일 (화)', exact: true });
  await expect(first.getByRole('group', { name: '자료구조 공부 시간' }).getByRole('button')).toHaveText(['3시간', '6시간', '10시간', '직접 정하기']);
  await expect(first.getByRole('button', { pressed: true })).toHaveCount(0);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(first.locator('.exam-problem')).toHaveText('공부 시간을 골라 주세요.');
  await expect(first.getByRole('button', { name: '3시간' })).toBeFocused();
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([]);
  await first.getByRole('button', { name: '6시간' }).click();
  await expect(first.getByRole('list', { name: '자료구조 단계별 시간' }).getByRole('listitem')).toHaveText(['개념 정리2시간 25분', '문제 풀이2시간 25분', '최종 복습1시간 10분']);
  await second.getByRole('button', { name: '직접 정하기' }).click();
  const own = second.getByRole('group', { name: '운영체제 직접 정한 공부 시간' });
  await expect(own.getByLabel('시간', { exact: true })).toBeFocused();
  await own.getByLabel('시간', { exact: true }).fill('0');
  await own.getByLabel('분', { exact: true }).selectOption('20');
  await expect(second.locator('.exam-problem')).toHaveText('공부 시간은 30분에서 100시간까지 정해 주세요.');
  await own.getByLabel('시간', { exact: true }).fill('4');
  await own.getByLabel('분', { exact: true }).selectOption('30');
  await expect(second.locator('.exam-problem')).toHaveCount(0);
  await expect(second.getByRole('list', { name: '운영체제 단계별 시간' }).getByRole('listitem')).toHaveText(['개념 정리1시간 50분', '문제 풀이1시간 45분', '최종 복습55분']);
  await expect(dialog.locator('.exam-total')).toHaveText('모두 10시간 30분');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();

  // 시작일: 14 days before the first exam has passed, so today; the plan runs to the last exam's start.
  await expect(heading(page, '언제부터 공부할까요?')).toBeFocused();
  await expect(dialog.getByLabel('공부 시작일')).toHaveValue('2026-11-24');
  await expect(dialog.locator('.exam-span')).toHaveText('11월 24일 (화) 오전 10:00부터 12월 8일 (화) 오후 1:00 시험 전까지');
  await expect(dialog.getByRole('heading', { name: '만들 할 일 6개 · 모두 10시간 30분' })).toBeVisible();
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();

  // 일정안: the answer's plan request is planner_create_plan's, unchanged.
  await expect(heading(page, '일정안을 골라 주세요')).toBeFocused();
  await expect(dialog.locator('.exam-lede')).toContainText('시험 2개의 할 일 6개를 만들었습니다. 11월 24일 (화) 오전 10:00부터 12월 8일 (화) 오후 1:00 시험 전까지 블록을 잡습니다.');
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([{ request: {
    exams: [{ exam_id: dataStructures.id, study_minutes: 360, template_id: null }, { exam_id: systems.id, study_minutes: 270, template_id: null }], start_date: '2026-11-24',
  } }]);
  const { tasks } = await plannerState(page);
  expect(tasks.map((task) => [task.title, task.due_at, task.estimate?.p50_minutes, task.splittable, task.priority])).toEqual([
    ['자료구조 개념 정리', dataStructures.start_at, 145, true, 3], ['자료구조 문제 풀이', dataStructures.start_at, 145, true, 3], ['자료구조 최종 복습', dataStructures.start_at, 70, true, 3],
    ['운영체제 개념 정리', systems.start_at, 110, true, 3], ['운영체제 문제 풀이', systems.start_at, 105, true, 3], ['운영체제 최종 복습', systems.start_at, 55, true, 3],
  ]);
  expect(tasks.map((task) => task.depends_on)).toEqual([[], [tasks[0].id], [tasks[1].id], [], [tasks[3].id], [tasks[4].id]]);
  const { goals } = await plannerIntakeState(page);
  expect(goals.map((goal) => [goal.title, goal.exam_commitment_id, goal.task_ids])).toEqual([
    ['자료구조 시험 준비', dataStructures.id, tasks.slice(0, 3).map((task) => task.id)], ['운영체제 시험 준비', systems.id, tasks.slice(3).map((task) => task.id)],
  ]);
  expect(await calls(page, 'planner_create_plan')).toEqual([{ plan: {
    scope: { task_ids: tasks.map((task) => task.id) }, horizon: { start: '2026-11-24T01:00:00.000Z', end: '2026-12-08T04:00:00.000Z' },
  } }]);
  await expect(dialog.getByRole('radiogroup', { name: '일정안' }).getByRole('radio', { name: '앞당겨 끝내기' })).toBeChecked();
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(heading(page, '일정을 확정했습니다')).toBeFocused();
  const { plans: [plan], blocks } = await plannerPlanState(page);
  expect(plan.status).toBe('active');
  // Every block is before its exam, each step after the one it waits for.
  for (const block of blocks) {
    const task = tasks.find((item) => item.id === block.task_id)!;
    expect(block.end_at <= task.due_at!).toBe(true);
    for (const before of task.depends_on) expect(blocks.filter((other) => other.task_id === before).every((other) => other.end_at <= block.start_at)).toBe(true);
  }
  await dialog.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('button', { name: '오늘', exact: true })).toHaveAttribute('aria-current', 'page');
  const today = page.getByRole('region', { name: '오늘의 블록', exact: true }).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
  await expect(today.first().locator('.event-title')).toHaveText('오전 10:00–11:30 자료구조 개념 정리');

  // Opened again, both exams are prepared: one has its block now, the other its next one.
  await openExamPrep(page);
  await expect(dialog.getByRole('checkbox')).toHaveCount(0);
  await expect(dialog.getByText('이 학기의 남은 시험은 모두 준비했습니다.')).toBeVisible();
  const prepared = dialog.getByRole('region', { name: '이미 준비한 시험' }).getByRole('listitem');
  await expect(prepared.locator('.exam-standing')).toHaveText(['지금 블록 진행 중', /^다음 블록 /]);
  await expect(dialog.getByRole('button', { name: '일정 잡기', exact: false })).toHaveCount(0);
  // Escape closes it and gives the focus back.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('button', { name: '시험 준비', exact: true })).toBeFocused();
});

test('a saved 틀 shares the study time by its steps, and a chosen first day starts the plan at its midnight', async ({ page }) => {
  const template = plannerTemplate({ name: '오답 노트 방식' });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures], availability: weekdays, templates: [template] });
  await page.goto('/');
  await openExamPrep(page);
  const dialog = flow(page);
  // The only exam is picked already.
  await expect(dialog.getByRole('checkbox', { name: '자료구조' })).toBeChecked();
  await dialog.getByRole('button', { name: '다음 · 시험 1개' }).click();

  const study = dialog.getByRole('group', { name: '자료구조 · 12월 3일 (목)', exact: true });
  await study.getByLabel('단계', { exact: true }).selectOption({ label: '틀 · 오답 노트 방식 (3단계)' });
  await study.getByRole('button', { name: '10시간' }).click();
  // 30 : 120 : 30, as split_study_minutes shares it.
  await expect(study.getByRole('list', { name: '자료구조 단계별 시간' }).getByRole('listitem')).toHaveText(['자료 조사1시간 40분', '초안 쓰기6시간 40분', '다듬고 검토1시간 40분']);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();

  // The first day is checked here before anything is sent.
  await expect(heading(page, '언제부터 공부할까요?')).toBeFocused();
  const day = dialog.getByLabel('공부 시작일');
  await expect(day).toHaveValue('2026-11-24');
  await day.fill('2026-11-20');
  await expect(dialog.getByRole('alert')).toHaveText('공부 시작일은 오늘부터 고를 수 있습니다.');
  await day.fill('2026-12-04');
  await expect(dialog.getByRole('alert')).toHaveText('공부 시작일은 첫 시험 전이어야 합니다.');
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(day).toBeFocused();
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([]);
  await day.fill('2026-11-30');
  await expect(dialog.getByRole('alert')).toHaveCount(0);
  await expect(dialog.locator('.exam-span')).toHaveText('11월 30일 (월)부터 12월 3일 (목) 오전 10:00 시험 전까지');
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();

  await expect(heading(page, '일정안을 골라 주세요')).toBeFocused();
  expect(await calls(page, 'planner_prepare_exam_reviews')).toEqual([{ request: { exams: [{ exam_id: dataStructures.id, study_minutes: 600, template_id: template.id }], start_date: '2026-11-30' } }]);
  const { tasks } = await plannerState(page);
  expect(tasks.map((task) => [task.title, task.estimate?.p50_minutes])).toEqual([['자료구조 자료 조사', 100], ['자료구조 초안 쓰기', 400], ['자료구조 다듬고 검토', 100]]);
  // The horizon: Monday's 00:00 in Seoul to the exam's start.
  expect(await calls(page, 'planner_create_plan')).toEqual([{ plan: {
    scope: { task_ids: tasks.map((task) => task.id) }, horizon: { start: '2026-11-29T15:00:00.000Z', end: '2026-12-03T01:00:00.000Z' },
  } }]);
  const { plans: [plan] } = await plannerPlanState(page);
  for (const candidate of plan.candidates) {
    expect(candidate.blocks.length).toBeGreaterThan(0);
    for (const block of candidate.blocks) expect(block.start_at >= '2026-11-29T15:00:00.000Z' && block.end_at <= dataStructures.start_at).toBe(true);
  }
  // Closing before approval keeps the tasks.
  await expect(dialog.locator('.exam-lede')).toContainText('지금 닫으면 할 일만 남습니다.');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect((await plannerState(page)).tasks).toHaveLength(3);
});

test('an exam prepared elsewhere meanwhile is refused (409) and read again, and its goal is scheduled instead', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures, systems], availability: weekdays });
  await page.goto('/');
  await openExamPrep(page);
  const dialog = flow(page);
  await dialog.getByRole('checkbox', { name: '자료구조' }).check();
  await dialog.getByRole('checkbox', { name: '운영체제' }).check();
  await dialog.getByRole('button', { name: '다음 · 시험 2개' }).click();
  await dialog.getByRole('group', { name: '자료구조 · 12월 3일 (목)', exact: true }).getByRole('button', { name: '3시간' }).click();
  await dialog.getByRole('group', { name: '운영체제 · 12월 8일 (화)', exact: true }).getByRole('button', { name: '6시간' }).click();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(heading(page, '언제부터 공부할까요?')).toBeFocused();

  // Another device prepares 운영체제 first: the whole preparation is refused and nothing is written.
  await prepareExamsElsewhere(page, { exams: [{ exam_id: systems.id, study_minutes: 180 }] });
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(heading(page, '준비할 시험을 골라 주세요')).toBeFocused();
  await expect(dialog.getByRole('alert')).toHaveText('이미 준비를 시작한 시험입니다. 만들어 둔 할 일로 계획을 세워 주세요.');
  expect((await plannerState(page)).tasks.map((task) => task.title)).toEqual(['운영체제 개념 정리', '운영체제 문제 풀이', '운영체제 최종 복습']);
  // 자료구조 stays picked; 운영체제 is listed as prepared, with nothing planned yet.
  await expect(dialog.getByRole('checkbox')).toHaveCount(1);
  await expect(dialog.getByRole('checkbox', { name: '자료구조' })).toBeChecked();
  const prepared = dialog.getByRole('region', { name: '이미 준비한 시험' }).getByRole('listitem');
  await expect(prepared).toHaveCount(1);
  await expect(prepared.locator('.exam-standing')).toHaveText('남은 할 일 3개 · 일정 없음');

  // 일정 잡기 plans that goal's open tasks from now to the exam.
  await prepared.getByRole('button', { name: '운영체제 일정 잡기' }).click();
  await expect(heading(page, '일정안을 골라 주세요')).toBeFocused();
  await expect(dialog.getByRole('list', { name: '시험 준비 단계' })).toHaveCount(0);
  await expect(dialog.locator('.exam-lede')).toContainText('‘운영체제 시험 준비’의 남은 할 일 3개로 일정안을 만듭니다. 11월 24일 (화) 오전 10:00부터 12월 8일 (화) 오후 1:00 시험 전까지 블록을 잡습니다.');
  const { goals } = await plannerIntakeState(page);
  expect(await calls(page, 'planner_create_plan')).toEqual([{ plan: {
    scope: { goal_id: goals[0].id }, horizon: { start: '2026-11-24T01:00:00.000Z', end: '2026-12-08T04:00:00.000Z' },
  } }]);
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(heading(page, '일정을 확정했습니다')).toBeFocused();
  await expect(dialog.getByRole('list', { name: '남은 할 일' }).getByRole('listitem')).toHaveText(['운영체제 개념 정리 · 1시간 15분', '운영체제 문제 풀이 · 1시간 10분', '운영체제 최종 복습 · 35분']);
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();

  // Opened again, 운영체제 shows its block and 자료구조, the only exam left, is picked.
  await page.getByRole('button', { name: '시험 준비', exact: true }).click();
  await expect(dialog.getByRole('region', { name: '이미 준비한 시험' }).locator('.exam-standing')).toHaveText(/^(다음 블록 |지금 블록 진행 중)/);
  await expect(dialog.getByRole('region', { name: '이미 준비한 시험' }).getByRole('button')).toHaveCount(0);
  await expect(dialog.getByRole('checkbox')).toHaveCount(1);
  await expect(dialog.getByRole('checkbox', { name: '자료구조' })).toBeChecked();
});

test('시험 준비 follows its switch, a refusal keeps the choices, and without hours the tasks wait for 설정 › 계획', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures], semesterSettings: { exam_prep: false } });
  await page.goto('/');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.locator('#semester-exams').getByRole('button', { name: '+ 시험 추가' })).toBeVisible();
  await expect(page.getByRole('button', { name: '시험 준비', exact: true })).toHaveCount(0);
  await page.getByRole('switch', { name: '시험 준비' }).click();
  await expect(page.getByRole('switch', { name: '시험 준비' })).toHaveAttribute('aria-checked', 'true');
  await page.getByRole('button', { name: '시험 준비', exact: true }).click();
  const dialog = flow(page);
  await expect(heading(page, '준비할 시험을 골라 주세요')).toBeFocused();
  // No weekly hours: the tasks can be made, the plan cannot.
  await expect(dialog.getByRole('region', { name: '가용 시간을 먼저 정해 주세요' })).toContainText('주간 가용 시간이 없으면 일정안은 만들지 못합니다.');
  await dialog.getByRole('button', { name: '다음 · 시험 1개' }).click();
  await dialog.getByRole('button', { name: '3시간' }).click();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();

  // The switch goes off elsewhere: the backend refuses, and the day and study stay.
  await page.evaluate(() => (window as any).__plannerFixture.invoke('planner_save_semester_settings',
    { settings: { calendar_view: true, exam_prep: false, overload_alerts: false } }, [{ id: 'planner', enabled: true }]));
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(dialog.getByRole('alert')).toHaveText('시험 준비가 꺼져 있습니다. 설정 › 학기에서 켜 주세요.');
  await expect(heading(page, '언제부터 공부할까요?')).toBeVisible();
  expect((await plannerState(page)).tasks).toEqual([]);
  await page.evaluate(() => (window as any).__plannerFixture.invoke('planner_save_semester_settings',
    { settings: { calendar_view: true, exam_prep: true, overload_alerts: false } }, [{ id: 'planner', enabled: true }]));
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(heading(page, '할 일 3개를 만들었습니다')).toBeFocused();
  await expect(dialog.getByRole('list', { name: '만든 할 일' }).getByRole('listitem')).toHaveText(['자료구조 개념 정리 · 1시간 15분', '자료구조 문제 풀이 · 1시간 10분', '자료구조 최종 복습 · 35분']);
  expect(await calls(page, 'planner_create_plan')).toEqual([]);
  await dialog.getByRole('button', { name: '설정 › 계획 열기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true })).toHaveAttribute('aria-current', 'page');
});

test('at 600 px every stage of 시험 준비 fits without scrolling sideways', async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 760 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures, systems], availability: weekdays });
  await page.goto('/');
  await openExamPrep(page);
  const dialog = flow(page);
  const fits = async () => {
    const box = await dialog.boundingBox();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(600);
    expect(await dialog.locator('.exam-body').evaluate((body) => body.scrollWidth <= body.clientWidth)).toBe(true);
    expect(await dialog.locator('.exam-foot').evaluate((foot) => foot.scrollWidth <= foot.clientWidth)).toBe(true);
  };
  await fits();
  await dialog.getByRole('checkbox', { name: '자료구조' }).check();
  await dialog.getByRole('checkbox', { name: '운영체제' }).check();
  await dialog.getByRole('button', { name: '다음 · 시험 2개' }).click();
  await dialog.getByRole('group', { name: '자료구조 · 12월 3일 (목)', exact: true }).getByRole('button', { name: '10시간' }).click();
  await dialog.getByRole('group', { name: '운영체제 · 12월 8일 (화)', exact: true }).getByRole('button', { name: '직접 정하기' }).click();
  await dialog.getByRole('group', { name: '운영체제 직접 정한 공부 시간' }).getByLabel('시간', { exact: true }).fill('12');
  await fits();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(heading(page, '언제부터 공부할까요?')).toBeFocused();
  await fits();
  await dialog.getByRole('button', { name: '할 일 만들기' }).click();
  await expect(heading(page, '일정안을 골라 주세요')).toBeFocused();
  await expect(dialog.getByRole('radiogroup', { name: '일정안' })).toBeVisible();
  await fits();
  // The approve button stays reachable at the foot.
  await expect(dialog.getByRole('button', { name: '이 일정으로 확정' })).toBeInViewport();
});
