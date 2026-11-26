import { expect, test, type Page } from '@playwright/test';
import { cybercampusTask, dialogMessages, mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerAvailability, plannerFocusState, plannerPlanState, plannerState } from './planner-fixture';

// The core flow end to end over mocked IPC (PHASE2-PLAN Z1): a 과제 on 과제·마감
// opens 계획 세우기 filled in, the questions and the manual draft make its
// tasks, a candidate is approved, 오늘 shows the blocks, and a focus on the
// first one is paused, resumed, finished and reviewed. The same flow over the
// real backend is src-tauri/src/planner/flow_tests.rs, and in the real window
// scripts/real-app-check.mjs. It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, family: 'cybercampus' };
const report = cybercampusTask({ title: '실습 과제 2', course_key: 'A1', category: 'report', item_id: '7', due_at: '2026-11-30T23:59' });
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });

const flow = (page: Page) => page.getByRole('dialog', { name: '계획 세우기', exact: true });
const pane = (page: Page) => page.getByRole('region', { name: '오늘의 블록', exact: true });
const rows = (page: Page) => pane(page).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
const timer = (page: Page) => page.getByRole('timer', { name: '집중한 시간' });
const tick = (page: Page, time: string) => page.clock.setFixedTime(new Date(`2026-11-24T${time}+09:00`));

test('a 과제 becomes a plan, 오늘 shows its blocks, and a focus on the first is reviewed', async ({ page }) => {
  await mockDesktop(page, { sourceList: [board], cybercampusId: '20990001', cybercampusTasks: [report], extensions: { planner: true } });
  await mockPlanner(page, { availability: weekdays });
  await page.goto('/');

  // 과제 → 계획 세우기, its title and due filled in from the 과제.
  await navigate(page, '과제·마감');
  await page.getByRole('button', { name: '실습 과제 2 계획 세우기', exact: true }).click();
  const dialog = flow(page);
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toHaveValue('실습 과제 2');
  await expect(dialog.getByLabel('마감 날짜 (선택)')).toHaveValue('2026-11-30');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();

  // 질문: the size is answered, the rest skipped; 단계: the manual draft approved as made.
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await dialog.getByLabel('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.').selectOption('small');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.getByRole('textbox', { name: '2단계 이름' })).toHaveValue('실습 과제 2');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();

  // 일정안: the first candidate that can be approved is picked and approved, then 오늘.
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expect(dialog).toContainText('할 일 3개를 만들었습니다.');
  await expect(dialog.getByRole('radiogroup', { name: '일정안' }).getByRole('radio', { name: '앞당겨 끝내기' })).toBeChecked();
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await dialog.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('button', { name: '오늘', exact: true })).toHaveAttribute('aria-current', 'page');

  // The tasks keep the 과제 as their origin and its due (23:59 in Korean time).
  const { tasks } = await plannerState(page);
  expect(tasks.map((task) => [task.title, task.due_at, task.origin])).toEqual(['작업 환경과 자료 준비하기', '실습 과제 2', '완료 기준에 맞춰 검토하기']
    .map((title) => [title, '2026-11-30T14:59:00.000Z', { kind: 'cybercampus', reference: ['A1', 'report', '7'] }]));

  // 오늘: the approved plan's first blocks of the day.
  const { plans: [plan], blocks } = await plannerPlanState(page);
  expect(plan.status).toBe('active');
  await expect(rows(page)).toHaveCount(Math.min(3, blocks.filter((block) => block.start_at < '2026-11-24T15:00:00.000Z').length));
  await expect(rows(page).first().locator('.event-title')).toHaveText('오전 10:00–11:00 작업 환경과 자료 준비하기');
  // It starts now.
  await expect(rows(page).first().locator('.event-meta')).toHaveText('지금 · 1시간');

  // 집중 from the first block: paused, resumed, finished.
  await rows(page).first().click();
  const popover = page.getByRole('dialog', { name: '작업 환경과 자료 준비하기 블록', exact: true });
  await expect(popover.getByRole('button', { name: '집중 시작' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('집중');
  await expect(timer(page)).toHaveText('0:00');
  await tick(page, '10:20:00');
  await expect(timer(page)).toHaveText('20:00');
  await page.getByRole('button', { name: '일시정지', exact: true }).click();
  await expect(page.getByRole('button', { name: '다시 시작', exact: true })).toBeFocused();
  await tick(page, '10:30:00');
  await page.keyboard.press('Enter');
  await tick(page, '10:45:00');
  await expect(timer(page)).toHaveText('35:00');
  await page.getByRole('button', { name: '끝내기', exact: true }).click();

  // One tap of review, then 오늘 counts the block done (DECISIONS D36: it leaves the blocks still to do).
  await expect(page.getByRole('heading', { name: '이번 집중은 어땠나요?' })).toBeFocused();
  await page.getByRole('group', { name: '결과' }).getByRole('button', { name: '다 했음' }).click();
  await expect(page.getByRole('heading', { name: '회고를 남겼습니다' })).toBeFocused();
  const { sessions: [session], reviews } = await plannerFocusState(page);
  expect([session.task_id, session.block_id, session.state, session.focused_sec, session.paused_sec])
    .toEqual([tasks[0].id, blocks[0].id, 'completed', 35 * 60, 10 * 60]);
  expect(reviews).toEqual([{ session_id: session.id, outcome: 'done', reason_chips: [], note: null }]);
  await page.getByRole('button', { name: '오늘로 돌아가기' }).click();
  await expect(pane(page).locator('.today-counts')).toHaveText('오늘 끝낸 블록 1개');
  await expect(pane(page).locator(`#today-block-row-${blocks[0].id}`)).toHaveCount(0);
  expect(await dialogMessages(page)).toEqual([]);
});
