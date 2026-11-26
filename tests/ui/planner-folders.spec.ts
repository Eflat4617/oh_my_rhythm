import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import { changePlannerProject, failPlannerNext, mockPlanner, plannerProject, plannerProjectState, plannerState, plannerTask, PLANNER_INBOX } from './planner-fixture';
import type { PlannerTask } from '../../src/lib/types';

// 할 일's folders (PlannerFolders.svelte in PlannerTasks.svelte): chips narrow
// the page to one folder, a folder is made, renamed, archived and brought back,
// and a task's form moves it. Only the IPC boundary is mocked
// (planner-fixture.ts). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const allDay = (date: string) => ({ due_at: `${date}T15:00:00.000Z`, due_all_day: true, due_date: date });
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });

const inbox = plannerProject();
const thesis = plannerProject({ id: id(0xe01), title: '졸업 논문', kind: 'normal', created_at: '2026-11-14T12:00:00.000Z', updated_at: '2026-11-14T12:00:00.000Z' });
const club = plannerProject({ id: id(0xe02), title: '동아리', kind: 'normal', created_at: '2026-11-15T12:00:00.000Z', updated_at: '2026-11-15T12:00:00.000Z' });
const shelved = plannerProject({ id: id(0xe03), title: '지난 학기', kind: 'normal', archived: true, version: 2, created_at: '2026-11-16T12:00:00.000Z', updated_at: '2026-11-17T12:00:00.000Z' });
const projects = [inbox, thesis, club, shelved];
const tasks = [
  task(1, '자료 조사', { project_id: thesis.id }),
  task(2, '초록 쓰기', { project_id: thesis.id, ...allDay('2026-11-25') }),
  task(3, '회비 정리', { project_id: club.id }),
  task(4, '책 반납'),
  task(5, '성적 확인', { project_id: shelved.id }),
  task(6, '참고문헌 정리', { project_id: thesis.id, status: 'done' }),
];

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

async function setup(page: Page, options: Parameters<typeof mockPlanner>[1] = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks, projects, ...options });
  await page.goto('/');
  await openTodos(page);
}

const folders = (page: Page) => page.getByRole('group', { name: '폴더', exact: true });
const chip = (page: Page, name: string) => folders(page).getByRole('button', { name, exact: true });
const listed = (page: Page) => page.locator('.planner-tasks .task-section .task-title');
const feedback = (page: Page) => page.locator('.planner-tasks .archive-feedback');
const row = (page: Page, title: string) => page.locator('.planner-tasks .task').filter({ has: page.locator('.task-title', { hasText: title }) });

test('folder chips narrow the page to one folder, its open and finished tasks', async ({ page }) => {
  await setup(page);

  // Archived folders wait behind their checkbox; the Inbox is 기본 폴더.
  await expect(folders(page).getByRole('button')).toHaveText(['전체 5', '기본 폴더 1', '졸업 논문 2', '동아리 1', '새 폴더']);
  await expect(chip(page, '전체 5')).toHaveAttribute('aria-pressed', 'true');
  await expect(listed(page)).toHaveText(['초록 쓰기', '자료 조사', '회비 정리', '책 반납', '성적 확인']);
  // Under 전체 a row names its folder unless it is the Inbox.
  await expect(row(page, '자료 조사').locator('.task-folder-name')).toHaveText('폴더: 졸업 논문');
  await expect(row(page, '성적 확인').locator('.task-folder-name')).toHaveText('폴더: 지난 학기');
  await expect(row(page, '책 반납').locator('.task-folder-name')).toHaveCount(0);

  await chip(page, '졸업 논문 2').click();
  await expect(chip(page, '졸업 논문 2')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.task-section h2')).toHaveText(['내일 1개', '마감 없음 1개']);
  await expect(listed(page)).toHaveText(['초록 쓰기', '자료 조사']);
  await expect(page.locator('.task-folder-name')).toHaveCount(0);
  await page.locator('.task-history summary').click();
  await expect(page.locator('.task-history summary')).toHaveText('완료한 할 일 1개');
  await expect(page.getByRole('list', { name: '완료한 할 일', exact: true }).locator('.task-title')).toHaveText(['참고문헌 정리']);

  await chip(page, '동아리 1').click();
  await expect(listed(page)).toHaveText(['회비 정리']);
  await expect(page.locator('.task-history summary')).toHaveText('완료한 할 일 0개');
  await expect(page.locator('.task-history')).toContainText('이 폴더에 완료한 할 일이 없습니다.');

  // The Inbox is renamed but has no 보관.
  await chip(page, '기본 폴더 1').click();
  await expect(page.getByRole('button', { name: '기본 폴더 폴더 이름 바꾸기', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: '기본 폴더 폴더 보관', exact: true })).toHaveCount(0);

  // An archived folder shows when asked and is brought back, not renamed.
  await page.getByRole('checkbox', { name: '보관한 폴더 보기', exact: true }).check();
  await chip(page, '지난 학기 보관됨 1').click();
  await expect(listed(page)).toHaveText(['성적 확인']);
  await expect(page.getByRole('button', { name: '지난 학기 폴더 되살리기', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: '지난 학기 폴더 이름 바꾸기', exact: true })).toHaveCount(0);
  await page.getByRole('checkbox', { name: '보관한 폴더 보기', exact: true }).uncheck();
  // The chosen archived folder keeps its chip until another is picked.
  await expect(chip(page, '지난 학기 보관됨 1')).toBeVisible();
  await chip(page, '전체 5').click();
  await expect(folders(page).getByRole('button', { name: /지난 학기/ })).toHaveCount(0);
});

test('a folder is made and named from the keyboard, and a new task goes into it', async ({ page }) => {
  await setup(page);

  const add = chip(page, '새 폴더');
  await add.focus();
  await page.keyboard.press('Enter');
  const name = page.getByRole('textbox', { name: '새 폴더 이름', exact: true });
  await expect(name).toBeFocused();
  // Escape leaves nothing made and returns to the button.
  await page.keyboard.insertText('임시');
  await page.keyboard.press('Escape');
  await expect(name).toHaveCount(0);
  await expect(add).toBeFocused();
  expect(await plannerProjectState(page)).toHaveLength(4);

  await page.keyboard.press('Enter');
  await expect(name).toHaveValue('');
  await expect(page.getByRole('button', { name: '만들기', exact: true })).toBeDisabled();
  await page.keyboard.insertText('팀 프로젝트');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('‘팀 프로젝트’ 폴더를 만들었습니다.');
  // The new folder is chosen and focused; it has no tasks yet.
  const made = chip(page, '팀 프로젝트 0');
  await expect(made).toBeFocused();
  await expect(made).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('heading', { name: '이 폴더에 남은 할 일이 없습니다', exact: true })).toBeVisible();
  const folder = (await plannerProjectState(page)).at(-1)!;
  expect(folder).toMatchObject({ title: '팀 프로젝트', kind: 'normal', archived: false, version: 1 });

  // A task added while the folder is chosen goes into it.
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  const choice = page.getByRole('combobox', { name: '폴더', exact: true });
  await expect(choice.locator('option:checked')).toHaveText('팀 프로젝트');
  await expect(choice.locator('option')).toHaveText(['기본 폴더', '졸업 논문', '동아리', '팀 프로젝트']);
  await page.keyboard.insertText('역할 나누기');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  await expect(listed(page)).toHaveText(['역할 나누기']);
  await expect(chip(page, '팀 프로젝트 1')).toBeVisible();
  expect((await plannerState(page)).tasks.find((item) => item.title === '역할 나누기')?.project_id).toBe(folder.id);

  // Added into another folder from here, it is not listed: the line says where it went.
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await page.keyboard.insertText('발표 연습');
  await choice.selectOption({ label: '졸업 논문' });
  await page.getByRole('button', { name: '추가', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 ‘졸업 논문’ 폴더에 추가했습니다.');
  await expect(listed(page)).toHaveText(['역할 나누기']);
  await expect(chip(page, '졸업 논문 3')).toBeVisible();

  // Under 전체 a new task goes to the Inbox, sent without a folder.
  await chip(page, '전체 7').click();
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await expect(choice.locator('option:checked')).toHaveText('기본 폴더');
  await page.keyboard.insertText('우산 챙기기');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  expect((await plannerState(page)).tasks.find((item) => item.title === '우산 챙기기')?.project_id).toBe(PLANNER_INBOX);
});

test('a folder is renamed, and a refused name keeps the form with the reason', async ({ page }) => {
  await setup(page);

  await chip(page, '졸업 논문 2').click();
  const rename = page.getByRole('button', { name: '졸업 논문 폴더 이름 바꾸기', exact: true });
  await rename.focus();
  await page.keyboard.press('Enter');
  const name = page.getByRole('textbox', { name: '폴더 이름', exact: true });
  await expect(name).toBeFocused();
  await expect(name).toHaveValue('졸업 논문');
  await page.keyboard.press('Escape');
  await expect(name).toHaveCount(0);
  await expect(rename).toBeFocused();

  // The backend's refusal stays in the form with what was typed.
  await failPlannerNext(page, 'planner_update_project', { code: 'validation_failed', message: '제목에 쓸 수 없는 문자가 있습니다.', issues: [{ path: 'title', message: '제목에 쓸 수 없는 문자가 있습니다.' }] });
  await page.keyboard.press('Enter');
  await name.fill('졸업 연구');
  await page.keyboard.press('Enter');
  await expect(page.locator('.folder-form [role=alert]')).toHaveText('제목에 쓸 수 없는 문자가 있습니다.');
  await expect(name).toHaveValue('졸업 연구');
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('폴더 이름을 바꿨습니다.');
  await expect(chip(page, '졸업 연구 2')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: '졸업 연구 폴더 이름 바꾸기', exact: true })).toBeFocused();
  expect((await plannerProjectState(page)).find((item) => item.id === thesis.id)).toMatchObject({ title: '졸업 연구', version: 2 });

  // The Inbox is renamed like any folder and stays the Inbox.
  await chip(page, '기본 폴더 1').click();
  await page.getByRole('button', { name: '기본 폴더 폴더 이름 바꾸기', exact: true }).click();
  await expect(page.locator('.folder-form')).toContainText('폴더를 고르지 않은 할 일이 들어가는 기본 폴더입니다.');
  await name.fill('받은 일');
  await page.keyboard.press('Enter');
  await expect(chip(page, '받은 일 1')).toBeVisible();
  expect((await plannerProjectState(page))[0]).toMatchObject({ id: PLANNER_INBOX, title: '받은 일', kind: 'inbox' });
  await expect(page.getByRole('button', { name: '받은 일 폴더 보관', exact: true })).toHaveCount(0);
});

test('a folder is archived with its tasks kept and brought back', async ({ page }) => {
  await setup(page);

  await chip(page, '동아리 1').click();
  await page.getByRole('button', { name: '동아리 폴더 보관', exact: true }).click();
  await expect(feedback(page)).toHaveText('‘동아리’ 폴더를 보관했습니다. 안의 할 일은 그대로 남고, 보관한 폴더 보기에서 되살릴 수 있습니다.');
  // Its chip leaves and the page lists every task again, its own included.
  await expect(chip(page, '전체 5')).toBeFocused();
  await expect(chip(page, '전체 5')).toHaveAttribute('aria-pressed', 'true');
  await expect(folders(page).getByRole('button', { name: /동아리/ })).toHaveCount(0);
  await expect(row(page, '회비 정리').locator('.task-folder-name')).toHaveText('폴더: 동아리');
  expect((await plannerProjectState(page)).find((item) => item.id === club.id)).toMatchObject({ archived: true, version: 2 });
  expect((await plannerState(page)).tasks.find((item) => item.title === '회비 정리')).toMatchObject({ project_id: club.id, version: 1 });

  // An archived folder is not offered to move a task into, but a task in one keeps it.
  await page.getByRole('button', { name: '회비 정리 수정', exact: true }).click();
  const choice = page.getByRole('combobox', { name: '폴더', exact: true });
  await expect(choice.locator('option')).toHaveText(['기본 폴더', '졸업 논문', '동아리 (보관됨)']);
  await expect(choice.locator('option:checked')).toHaveText('동아리 (보관됨)');
  await page.getByRole('button', { name: '취소', exact: true }).click();

  await page.getByRole('checkbox', { name: '보관한 폴더 보기', exact: true }).check();
  await chip(page, '동아리 보관됨 1').click();
  // A new task in an archived folder's view goes to the Inbox, and the line says so.
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await expect(choice.locator('option:checked')).toHaveText('기본 폴더');
  await page.keyboard.insertText('동방 청소');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 기본 폴더에 추가했습니다.');
  await expect(listed(page)).toHaveText(['회비 정리']);
  expect((await plannerState(page)).tasks.find((item) => item.title === '동방 청소')?.project_id).toBe(PLANNER_INBOX);
  await page.getByRole('button', { name: '동아리 폴더 되살리기', exact: true }).click();
  await expect(feedback(page)).toHaveText('‘동아리’ 폴더를 되살렸습니다.');
  await expect(page.getByRole('button', { name: '동아리 폴더 보관', exact: true })).toBeFocused();
  await expect(chip(page, '동아리 1')).toHaveAttribute('aria-pressed', 'true');

  // With archived folders shown, an archived one stays chosen.
  await page.getByRole('button', { name: '동아리 폴더 보관', exact: true }).click();
  await expect(chip(page, '동아리 보관됨 1')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: '동아리 폴더 되살리기', exact: true })).toBeFocused();
});

test('a task moves to another folder from its form', async ({ page }) => {
  await setup(page);

  await chip(page, '졸업 논문 2').click();
  await page.getByRole('button', { name: '자료 조사 수정', exact: true }).click();
  const choice = page.getByRole('combobox', { name: '폴더', exact: true });
  await expect(choice.locator('option')).toHaveText(['기본 폴더', '졸업 논문', '동아리']);
  await expect(choice.locator('option:checked')).toHaveText('졸업 논문');
  await choice.selectOption({ label: '동아리' });
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 ‘동아리’ 폴더로 옮겼습니다.');
  // It leaves the folder shown; focus goes to the row before it.
  await expect(listed(page)).toHaveText(['초록 쓰기']);
  await expect(page.locator(`#planner-task-check-${id(2)}`)).toBeFocused();
  await expect(chip(page, '동아리 2')).toBeVisible();
  expect((await plannerState(page)).tasks.find((item) => item.title === '자료 조사')).toMatchObject({ project_id: club.id, version: 2 });

  // Moved with another change, it is simply edited.
  await chip(page, '동아리 2').click();
  await page.getByRole('button', { name: '회비 정리 수정', exact: true }).click();
  await page.getByRole('textbox', { name: '제목', exact: true }).fill('회비 정산');
  await choice.selectOption({ label: '기본 폴더' });
  await page.getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('할 일을 고쳤습니다.');
  await expect(listed(page)).toHaveText(['자료 조사']);
  expect((await plannerState(page)).tasks.find((item) => item.id === id(3))).toMatchObject({ title: '회비 정산', project_id: PLANNER_INBOX });

  // Chips wait while a form is open, so the edited row cannot leave the page under it.
  await page.getByRole('button', { name: '자료 조사 수정', exact: true }).click();
  await expect(chip(page, '전체 5')).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(chip(page, '전체 5')).toBeEnabled();
});

test('a folder changed elsewhere is read again before a rename or an archive goes through', async ({ page }) => {
  await setup(page);

  await chip(page, '졸업 논문 2').click();
  await changePlannerProject(page, thesis.id, { title: '졸업 연구' });
  await page.getByRole('button', { name: '졸업 논문 폴더 이름 바꾸기', exact: true }).click();
  const name = page.getByRole('textbox', { name: '폴더 이름', exact: true });
  await name.fill('논문');
  await page.keyboard.press('Enter');
  await expect(page.locator('.folder-form [role=alert]')).toHaveText('그사이 다른 곳에서 폴더가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(chip(page, '졸업 연구 2')).toHaveAttribute('aria-pressed', 'true');
  await expect(name).toHaveValue('논문');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('폴더 이름을 바꿨습니다.');
  await expect(chip(page, '논문 2')).toBeVisible();
  expect((await plannerProjectState(page)).find((item) => item.id === thesis.id)).toMatchObject({ title: '논문', version: 3 });

  // Archived elsewhere meanwhile: the refusal reads it again, and it is brought back from here.
  await chip(page, '동아리 1').click();
  await changePlannerProject(page, club.id, { archived: true });
  await page.getByRole('button', { name: '동아리 폴더 보관', exact: true }).click();
  await expect(page.locator('.folder-error')).toHaveText('그사이 다른 곳에서 폴더가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.');
  await expect(chip(page, '동아리 보관됨 1')).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: '동아리 폴더 되살리기', exact: true }).click();
  await expect(feedback(page)).toHaveText('‘동아리’ 폴더를 되살렸습니다.');
  await expect(page.locator('.folder-error')).toHaveCount(0);
});

test('without the folder list the page lists every task and adds to the Inbox', async ({ page }) => {
  await setup(page, { failNext: { planner_list_projects: { code: 'internal_error', message: '잠시 뒤 다시 시도해 주세요.', issues: [] } } });

  await expect(listed(page)).toHaveText(['초록 쓰기', '자료 조사', '회비 정리', '책 반납', '성적 확인']);
  await expect(folders(page)).toHaveCount(0);
  await expect(page.locator('.task-folder-name')).toHaveCount(0);
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await expect(page.getByRole('combobox', { name: '폴더', exact: true })).toHaveCount(0);
  await page.keyboard.insertText('우산 챙기기');
  await page.keyboard.press('Enter');
  await expect(feedback(page)).toHaveText('할 일을 추가했습니다.');
  // The next read brings the folders.
  await expect(chip(page, '전체 6')).toBeVisible();
  expect((await plannerState(page)).tasks.find((item) => item.title === '우산 챙기기')?.project_id).toBe(PLANNER_INBOX);
});

test('the folder row and its form fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  const long = plannerProject({ id: id(0xe04), title: '아주 긴 이름의 폴더 '.repeat(12).trim(), kind: 'normal', created_at: '2026-11-18T12:00:00.000Z' });
  await setup(page, { projects: [...projects, long] });

  await chip(page, '졸업 논문 2').click();
  await page.getByRole('button', { name: '졸업 논문 폴더 이름 바꾸기', exact: true }).click();
  await page.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await expect(page.getByRole('combobox', { name: '폴더', exact: true })).toBeVisible();
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
  // A long name is cut in its chip, which stays inside the page.
  const bar = await folders(page).boundingBox();
  const longChip = await folders(page).getByRole('button', { name: new RegExp(`^${long.title}`) }).boundingBox();
  expect(longChip!.x + longChip!.width).toBeLessThanOrEqual(bar!.x + bar!.width + 1);
});
