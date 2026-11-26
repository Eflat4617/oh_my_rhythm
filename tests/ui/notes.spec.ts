import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerNote, mockPlanner, plannerGoal, plannerNote, plannerNoteState, plannerNoteUsage, plannerProject, plannerTask } from './planner-fixture';
import type { PlannerNote, PlannerNoteLink, PlannerTask } from '../../src/lib/types';

// 노트 (NotesView.svelte): the planner's notes, searched as Rhythm searches
// (parts of words, one and two characters too), written and deleted, linked
// to goals, folders and tasks, narrowed to one of them, and each note's AI
// permission and usage. Only the IPC boundary is mocked (planner-fixture.ts).
// It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
const link = (n: number, target_kind: PlannerNoteLink['target_kind'], target_id: string): PlannerNoteLink =>
  ({ id: id(0xa500 + n), target_kind, target_id, title: null, created_at: '2026-11-20T12:00:00.000Z' });
const note = (n: number, title: string, body_md: string, day: number, overrides: Partial<PlannerNote> = {}) => plannerNote({
  id: id(0xa000 + n), title, body_md, created_at: '2026-11-' + day + 'T12:00:00.000Z', updated_at: '2026-11-' + day + 'T12:00:00.000Z', ...overrides,
});

const thesis = plannerProject({ id: id(0xe01), title: '졸업 논문', kind: 'normal' });
const goal = plannerGoal({ id: id(0xc01), title: '기말 보고서', task_ids: [id(1)] });
const tasks = [
  task(1, '자료 조사', { project_id: thesis.id, description: '도서관 DB에서 논문 세 편 찾기' }),
  task(2, '초록 쓰기'),
  task(3, '발표 준비'),
];
const reading = note(1, '논문 읽기 메모', '논문을 읽고 핵심 주장을 정리한다.\n참고문헌 정리 필요 (DB)', 22);
const results = note(2, '실험 결과', '초록에 넣을 수치: 정확도 92%', 23, { version: 2 });
const script = note(3, '발표 대본', '책 3장 인용', 21, { links: [link(1, 'task', id(3))] });
const draftNote = note(4, '초록 초안', '', 20);
const notes = [reading, results, script, draftNote];

async function setup(page: Page, options: Parameters<typeof mockPlanner>[1] = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { tasks, goals: [goal], projects: [plannerProject(), thesis], notes, ...options });
  await page.goto('/');
  await openNotes(page);
}

async function openNotes(page: Page) {
  await navigate(page, '노트');
  await expect(page.getByRole('heading', { level: 1, name: '노트', exact: true })).toBeVisible();
}

const listed = (page: Page) => page.locator('.note-list .note-item-title');
const item = (page: Page, title: string) => page.locator('.note-item').filter({ has: page.locator('.note-item-title', { hasText: title }) });
const search = (page: Page) => page.getByRole('searchbox', { name: '노트 검색', exact: true });
const title = (page: Page) => page.getByRole('textbox', { name: '제목', exact: true });
const body = (page: Page) => page.getByRole('textbox', { name: '본문', exact: true });
const save = (page: Page) => page.getByRole('button', { name: '저장', exact: true });
const feedback = (page: Page) => page.locator('.note-editor .note-feedback');
const pills = (page: Page) => page.locator('.note-links .note-link');
const stored = async (page: Page, noteId: string) => (await plannerNoteState(page)).find((item) => item.id === noteId);

test('the sidebar lists 노트 below 할 일, and search finds parts of words of one, two and three characters', async ({ page }) => {
  await setup(page);

  const menu = page.getByRole('navigation', { name: '기본 탐색', exact: true }).locator('.source-list').first().getByRole('button');
  expect((await menu.allTextContents()).slice(0, 4).map((text) => text.trim())).toEqual(['오늘', '할 일', '노트', '받은 소식 2읽지 않은 공지 2개']);
  // The latest change first, with a line of the body and the links.
  await expect(listed(page)).toHaveText(['실험 결과', '논문 읽기 메모', '발표 대본', '초록 초안']);
  await expect(item(page, '발표 대본').locator('.note-item-meta')).toHaveText('11월 21일 · 연결 1개');
  await expect(item(page, '논문 읽기 메모').locator('.note-item-snippet')).toHaveText('논문을 읽고 핵심 주장을 정리한다. 참고문헌 정리 필요 (DB)');

  // One character.
  await search(page).fill('책');
  await expect(listed(page)).toHaveText(['발표 대본']);
  await expect(item(page, '발표 대본').locator('mark')).toHaveText('책');
  // Two characters inside a word: 문을 is in 논문을.
  await search(page).fill('문을');
  await expect(listed(page)).toHaveText(['논문 읽기 메모']);
  await expect(item(page, '논문 읽기 메모').locator('.note-item-snippet mark')).toHaveText('문을');
  // Three characters through the index.
  await search(page).fill('참고문');
  await expect(listed(page)).toHaveText(['논문 읽기 메모']);
  await expect(item(page, '논문 읽기 메모').locator('.note-item-snippet mark')).toHaveText('참고문');
  // Every term must match; case and full-width forms fold.
  await search(page).fill('논문 실험');
  await expect(page.getByRole('heading', { name: '‘논문 실험’에 맞는 노트가 없습니다', exact: true })).toBeVisible();
  await search(page).fill('ＤＢ');
  await expect(listed(page)).toHaveText(['논문 읽기 메모']);
  await expect(item(page, '논문 읽기 메모').locator('.note-item-snippet mark')).toHaveText('DB');
  await search(page).fill('정확도 92');
  await expect(listed(page)).toHaveText(['실험 결과']);
  // A title match comes before a later note that has it in the body only.
  await search(page).fill('초록');
  await expect(listed(page)).toHaveText(['초록 초안', '실험 결과']);
  // Punctuation alone finds nothing; an empty field lists every note again.
  await search(page).fill('!!');
  await expect(page.getByRole('heading', { name: '‘!!’에 맞는 노트가 없습니다', exact: true })).toBeVisible();
  await search(page).fill('');
  await expect(listed(page)).toHaveText(['실험 결과', '논문 읽기 메모', '발표 대본', '초록 초안']);
  const queries = await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'planner_list_notes').map((call: any) => call.args.query.q ?? null));
  expect(queries).toEqual([null, '책', '문을', '참고문', '논문 실험', 'ＤＢ', '정확도 92', '초록', '!!', null]);
});

test('a new note is written in Markdown as it is, saved, changed and deleted', async ({ page }) => {
  await setup(page);

  await page.getByRole('button', { name: '새 노트', exact: true }).click();
  await expect(title(page)).toBeFocused();
  await expect(page.locator('.note-state')).toHaveText('새 노트');
  await body(page).fill('## 할 것\n- **굵게** 쓴 글');
  await expect(page.locator('.note-state')).toHaveText('저장하지 않은 변경');
  // No title, no note.
  await save(page).click();
  await expect(page.locator('.note-editor [role=alert]')).toHaveText('제목을 입력해 주세요.');
  await title(page).fill('  세미나 준비 ');
  await save(page).click();
  await expect(feedback(page)).toHaveText('노트를 만들었습니다.');
  await expect(title(page)).toHaveValue('세미나 준비');
  await expect(page.locator('.note-state')).toHaveText('저장됨 · 11월 24일 (화) 오전 10:00');
  await expect(listed(page).first()).toHaveText('세미나 준비');
  await expect(item(page, '세미나 준비')).toHaveAttribute('aria-current', 'true');
  const made = (await plannerNoteState(page)).find((item) => item.title === '세미나 준비')!;
  expect(made).toMatchObject({ body_md: '## 할 것\n- **굵게** 쓴 글', llm_allowed: false, source: 'manual', links: [], version: 1 });
  // The body stays Markdown text: nothing is rendered.
  await expect(page.locator('.note-editor strong, .note-editor h2')).toHaveCount(0);

  // Ctrl+S saves too.
  await body(page).fill('## 할 것\n- **굵게** 쓴 글 끝');
  await body(page).press('Control+s');
  await expect(feedback(page)).toHaveText('노트를 저장했습니다.');
  expect(await stored(page, made.id)).toMatchObject({ body_md: '## 할 것\n- **굵게** 쓴 글 끝', version: 2 });

  await answerDialogs(page, 'cancel', 'ok');
  await page.getByRole('button', { name: '삭제', exact: true }).click();
  await expect(title(page)).toHaveValue('세미나 준비');
  await page.getByRole('button', { name: '삭제', exact: true }).click();
  await expect(page.locator('.notes-feedback')).toHaveText('노트를 삭제했습니다.');
  expect((await dialogMessages(page)).at(-1)).toBe("'세미나 준비' 노트를 삭제할까요? 삭제한 노트는 휴지통에 들어가지 않아 되살릴 수 없습니다.");
  await expect(item(page, '세미나 준비')).toHaveCount(0);
  await expect(page.locator('.note-editor')).toHaveCount(0);
  // Focus goes to the note that took its place.
  await expect(item(page, '실험 결과')).toBeFocused();
  expect(await stored(page, made.id)).toBeUndefined();
});

test('leaving a note saves it, and one without a title is dropped only when confirmed', async ({ page }) => {
  await setup(page);

  await item(page, '논문 읽기 메모').click();
  await expect(title(page)).toBeFocused();
  await body(page).fill('다시 쓴 메모');
  await item(page, '실험 결과').click();
  await expect(title(page)).toHaveValue('실험 결과');
  expect(await stored(page, reading.id)).toMatchObject({ body_md: '다시 쓴 메모', version: 2 });
  // The saved note is now the latest change.
  await expect(listed(page)).toHaveText(['논문 읽기 메모', '실험 결과', '발표 대본', '초록 초안']);

  await page.getByRole('button', { name: '새 노트', exact: true }).click();
  await body(page).fill('제목 없는 글');
  await answerDialogs(page, 'cancel');
  await item(page, '발표 대본').click();
  await expect(body(page)).toHaveValue('제목 없는 글');
  expect((await dialogMessages(page)).at(-1)).toBe('제목이 없어 저장할 수 없습니다. 이 노트에 쓴 내용을 버릴까요?');
  await answerDialogs(page, 'ok');
  await item(page, '발표 대본').click();
  await expect(title(page)).toHaveValue('발표 대본');
  expect(await plannerNoteState(page)).toHaveLength(4);

  // Another page: the change goes out as the page closes.
  await body(page).fill('책 4장도 인용');
  await navigate(page, '할 일');
  await expect.poll(async () => (await stored(page, script.id))?.body_md).toBe('책 4장도 인용');
});

test('a note links to goals, folders and tasks, and the list narrows to one of them', async ({ page }) => {
  await setup(page);

  await item(page, '논문 읽기 메모').click();
  const links = page.getByRole('group', { name: '연결', exact: true });
  await expect(links).toContainText('연결한 목표·폴더·할 일이 없습니다.');
  const picker = page.getByRole('combobox', { name: '연결할 항목', exact: true });
  expect(await picker.locator('optgroup').evaluateAll((groups) => groups.map((group) => group.getAttribute('label')))).toEqual(['목표', '폴더', '할 일']);
  await expect(picker.locator('optgroup[label="폴더"] option')).toHaveText(['기본 폴더', '졸업 논문']);
  for (const choice of ['기말 보고서', '졸업 논문', '자료 조사']) {
    await picker.selectOption({ label: choice });
    await page.getByRole('button', { name: '연결', exact: true }).click();
    await expect(picker).toBeFocused();
  }
  await expect(feedback(page)).toHaveText('할 일 ‘자료 조사’에 연결했습니다.');
  await expect(pills(page).locator('.note-link-kind')).toHaveText(['목표', '폴더', '할 일']);
  await expect(pills(page).locator('.note-link-title')).toHaveText(['기말 보고서', '졸업 논문', '자료 조사']);
  // What is linked is not offered again.
  await expect(picker.locator('option', { hasText: '자료 조사' })).toHaveCount(0);
  expect((await stored(page, reading.id))!.links.map((item) => item.target_kind)).toEqual(['goal', 'project', 'task']);
  expect((await stored(page, reading.id))!.version).toBe(4);

  await page.getByRole('button', { name: '폴더 졸업 논문 연결 빼기', exact: true }).click();
  await expect(pills(page).locator('.note-link-title')).toHaveText(['기말 보고서', '자료 조사']);
  await expect(page.getByRole('button', { name: '할 일 자료 조사 연결 빼기', exact: true })).toBeFocused();
  expect((await stored(page, reading.id))!.links.map((item) => item.target_id)).toEqual([goal.id, id(1)]);
  await expect(item(page, '논문 읽기 메모').locator('.note-item-meta')).toHaveText('오전 10:00 · 연결 2개');

  // The list narrows to one task's notes; a new note there is linked to it.
  const filter = page.getByRole('combobox', { name: '연결', exact: true });
  await filter.selectOption({ label: '발표 준비' });
  await expect(listed(page)).toHaveText(['발표 대본']);
  await expect(page.getByRole('list', { name: '할 일 ‘발표 준비’의 노트', exact: true })).toBeVisible();
  await page.getByRole('button', { name: '새 노트', exact: true }).click();
  await expect(pills(page).locator('.note-link-title')).toHaveText(['발표 준비']);
  await page.keyboard.insertText('발표 연습');
  await save(page).click();
  await expect(feedback(page)).toHaveText('노트를 만들었습니다.');
  await expect(listed(page)).toHaveText(['발표 연습', '발표 대본']);
  const made = (await plannerNoteState(page)).find((item) => item.title === '발표 연습')!;
  expect(made.links).toMatchObject([{ target_kind: 'task', target_id: id(3), title: '발표 준비' }]);

  await filter.selectOption({ label: '기말 보고서' });
  await expect(listed(page)).toHaveText(['논문 읽기 메모']);
  await filter.selectOption({ label: '모든 노트' });
  await expect(listed(page)).toHaveCount(5);
});

test('a task row opens its notes, and its memo becomes a note once', async ({ page }) => {
  await setup(page);

  await navigate(page, '할 일');
  await page.getByRole('button', { name: '자료 조사 노트', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: '노트', exact: true })).toBeVisible();
  await expect(page.getByRole('combobox', { name: '연결', exact: true })).toHaveValue('task:' + id(1));
  await expect(page.getByRole('heading', { name: '이 할 일에 연결한 노트가 없습니다', exact: true })).toBeVisible();

  await page.getByRole('button', { name: '메모를 노트로 옮기기', exact: true }).click();
  await expect(page.locator('.notes-feedback')).toHaveText('할 일의 메모를 노트로 옮겼습니다. 할 일의 메모는 그대로 남습니다.');
  await expect(title(page)).toHaveValue('자료 조사');
  await expect(body(page)).toHaveValue('도서관 DB에서 논문 세 편 찾기');
  await expect(page.locator('.note-editor')).toContainText('‘자료 조사’ 할 일의 메모를 옮긴 노트입니다. 할 일의 메모와는 따로 고칩니다.');
  await expect(pills(page).locator('.note-link-title')).toHaveText(['자료 조사']);
  await expect(listed(page)).toHaveText(['자료 조사']);
  // Once is enough while that note lives.
  await expect(page.getByRole('button', { name: '메모를 노트로 옮기기', exact: true })).toHaveCount(0);
  const made = (await plannerNoteState(page)).find((item) => item.source === 'task_description')!;
  expect(made).toMatchObject({ source_task_id: id(1), llm_allowed: false, version: 1 });

  // Opened from the sidebar, 노트 lists every note again.
  await navigate(page, '오늘');
  await navigate(page, '노트');
  await expect(page.getByRole('combobox', { name: '연결', exact: true })).toHaveValue('');
  await expect(listed(page)).toHaveCount(5);
});

test('each note keeps its own AI permission and lists the AI calls it went to', async ({ page }) => {
  await setup(page, {
    noteUsage: [
      plannerNoteUsage(results.id, { id: id(0xa801), document_version: 1, sent_bytes: 512, created_at: '2026-11-21T03:00:00.000Z' }),
      plannerNoteUsage(results.id, { id: id(0xa802), document_version: 2, sent_bytes: 3_174, status: 'budget_exceeded', created_at: '2026-11-23T05:30:00.000Z' }),
    ],
  });

  await item(page, '실험 결과').click();
  const allow = page.getByRole('checkbox', { name: 'AI에 보내도 됨', exact: true });
  await expect(allow).not.toBeChecked();
  await page.locator('.note-usage summary').click();
  const usage = page.getByRole('list', { name: 'AI 사용 기록', exact: true }).locator('li');
  await expect(usage.locator('.usage-title')).toHaveText(['계획 세우기 단계 나누기 · 예산 초과로 멈춤', '계획 세우기 단계 나누기 · 보냄']);
  await expect(usage.locator('.usage-meta')).toHaveText([
    '11월 23일 (월) 오후 2:30 · api.deepseek.com · deepseek-chat · 3.1KB',
    '11월 21일 (토) 오후 12:00 · api.deepseek.com · deepseek-chat · 512바이트 · 그 뒤 노트가 바뀜',
  ]);

  await allow.check();
  await expect(feedback(page)).toHaveText('이 노트를 AI에 보낼 수 있게 했습니다.');
  expect(await stored(page, results.id)).toMatchObject({ llm_allowed: true, version: 3 });
  await expect(item(page, '실험 결과').locator('.note-item-meta')).toContainText('AI 허용');
  // Any change makes what was sent before stale.
  await expect(usage.locator('.usage-meta').first()).toContainText('그 뒤 노트가 바뀜');
  await allow.uncheck();
  await expect(feedback(page)).toHaveText('이 노트를 AI에 보내지 않습니다.');
  expect(await stored(page, results.id)).toMatchObject({ llm_allowed: false, version: 4 });

  await item(page, '발표 대본').click();
  await page.locator('.note-usage summary').click();
  await expect(page.locator('.note-usage')).toContainText('이 노트를 AI에 보낸 적이 없습니다.');

  // A new note takes the permission with it.
  await page.getByRole('button', { name: '새 노트', exact: true }).click();
  await expect(page.locator('.note-usage')).toHaveCount(0);
  await page.keyboard.insertText('허용한 새 노트');
  await allow.check();
  await save(page).click();
  await expect(feedback(page)).toHaveText('노트를 만들었습니다.');
  expect((await plannerNoteState(page)).find((item) => item.title === '허용한 새 노트')).toMatchObject({ llm_allowed: true, version: 1 });
});

test('a note changed or deleted elsewhere is read again, and what was typed stays', async ({ page }) => {
  await setup(page);

  await item(page, '논문 읽기 메모').click();
  await body(page).fill('여기서 고친 본문');
  await changePlannerNote(page, reading.id, { title: '다른 기기의 제목', body_md: '다른 기기의 본문' });
  await save(page).click();
  await expect(page.locator('.note-editor [role=alert]')).toHaveText('그사이 다른 곳에서 이 노트가 바뀌어 최신 내용을 다시 불러왔습니다. 고친 내용은 남겨 두었으니 확인한 뒤 다시 저장해 주세요.');
  await expect(title(page)).toHaveValue('다른 기기의 제목');
  await expect(body(page)).toHaveValue('여기서 고친 본문');
  await expect(item(page, '다른 기기의 제목')).toBeVisible();
  await save(page).click();
  await expect(feedback(page)).toHaveText('노트를 저장했습니다.');
  expect(await stored(page, reading.id)).toMatchObject({ title: '다른 기기의 제목', body_md: '여기서 고친 본문', version: 3 });

  // A note deleted elsewhere closes with the reason, and leaves the list.
  await changePlannerNote(page, results.id, { deleted: true });
  await item(page, '실험 결과').click();
  await page.getByRole('checkbox', { name: 'AI에 보내도 됨', exact: true }).click();
  await expect(page.locator('.notes-view > [role=alert]')).toHaveText('이 노트는 그사이 다른 곳에서 삭제되었습니다.');
  await expect(page.locator('.note-editor')).toHaveCount(0);
  await expect(item(page, '실험 결과')).toHaveCount(0);
  await expect(page.getByRole('button', { name: '새 노트', exact: true })).toBeFocused();
});

test('a list that cannot be read says so and reads again', async ({ page }) => {
  await setup(page, { failNext: { planner_list_notes: { code: 'internal_error', message: '계획 데이터를 저장하지 못했습니다.', issues: [] } } });

  await expect(page.locator('.notes-view > [role=alert]')).toHaveText('노트를 불러오지 못했습니다. 계획 데이터를 저장하지 못했습니다.다시 시도');
  await page.getByRole('button', { name: '다시 시도', exact: true }).click();
  await expect(listed(page)).toHaveCount(4);
  await expect(page.locator('.notes-view > [role=alert]')).toHaveCount(0);
});

test('a narrow window shows the list or the open note, never both', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await setup(page);

  await expect(page.locator('.note-editor-empty')).toBeHidden();
  await item(page, '발표 대본').click();
  await expect(page.locator('.note-list')).toBeHidden();
  await expect(title(page)).toBeVisible();
  const box = await page.locator('.note-editor').boundingBox();
  expect(box!.x + box!.width).toBeLessThanOrEqual(640);
  await page.getByRole('button', { name: '노트 목록', exact: true }).click();
  await expect(page.locator('.note-editor')).toHaveCount(0);
  await expect(item(page, '발표 대본')).toBeFocused();
});
