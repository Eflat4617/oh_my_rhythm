import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop } from './fixture';
import { mockPlanner, plannerGoal, plannerNote, plannerNoteState, plannerProject, plannerTask } from './planner-fixture';
import { backListening, mockBackButton, pressBack, settled } from './phone-fixture';
import type { PlannerNote, PlannerNoteLink } from '../../src/lib/types';

// 노트 on the phone (PHASE6-PLAN §2.1, task C30) in Android's WebView, over mocked IPC: the list and
// the open note take turns at any width, the back button returns from the note to the list as
// 노트 목록 does (saving it first, or asking before a note without a title is dropped), the note's
// head with 저장 stays at the top while it scrolls since there is no ⌘S, the type is two steps up
// and the controls a thumb's size. The real WebView is checked on the emulator (Z5). It is Tuesday
// 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
const link = (n: number, target_kind: PlannerNoteLink['target_kind'], target_id: string): PlannerNoteLink =>
  ({ id: id(0xa500 + n), target_kind, target_id, title: null, created_at: '2026-11-20T12:00:00.000Z' });
const note = (n: number, title: string, body_md: string, day: number, overrides: Partial<PlannerNote> = {}) => plannerNote({
  id: id(0xa000 + n), title, body_md, created_at: '2026-11-' + day + 'T12:00:00.000Z', updated_at: '2026-11-' + day + 'T12:00:00.000Z', ...overrides,
});
const tasks = [plannerTask({ id: id(1), title: '자료 조사' }), plannerTask({ id: id(2), title: '발표 준비' })];
const goal = plannerGoal({ id: id(0xc01), title: '기말 보고서', task_ids: [id(1)] });
const reading = note(1, '논문 읽기 메모', '논문을 읽고 핵심 주장을 정리한다.\n참고문헌 정리 필요 (DB)', 22, { links: [link(1, 'task', id(2))] });
const results = note(2, '실험 결과', '초록에 넣을 수치: 정확도 92%', 23, { version: 2 });
// A long note: its head must stay at hand while it scrolls.
const lecture = note(3, '강의 정리', Array.from({ length: 60 }, (_, line) => (line + 1) + '. 강의에서 다룬 내용').join('\n'), 21);

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const list = (page: Page) => page.getByRole('region', { name: '노트 목록', exact: true });
const editor = (page: Page) => page.getByRole('region', { name: '노트 편집', exact: true });
const item = (page: Page, note: PlannerNote) => page.locator('#planner-note-' + note.id);
const noteTitle = (page: Page) => page.getByRole('textbox', { name: '제목', exact: true });
const body = (page: Page) => page.getByRole('textbox', { name: '본문', exact: true });
const toList = (page: Page) => page.getByRole('button', { name: '노트 목록', exact: true });
const save = (page: Page) => page.getByRole('button', { name: '저장', exact: true });
const stored = async (page: Page, noteId: string) => (await plannerNoteState(page)).find((entry) => entry.id === noteId);
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
async function small(page: Page, selector: string, least = 44) {
  const controls = page.locator(selector);
  await settled(controls);
  return controls.evaluateAll((elements, least) => elements
    .filter((element) => element.getClientRects().length)
    .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
    .filter(({ box }) => box.width < least || box.height < least)
    .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);
}

async function open(page: Page) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks, goals: [goal], projects: [plannerProject()], notes: [reading, results, lecture] });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  // 노트 has no tab: it is in 더 보기.
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '노트', exact: true }).click();
  await expect(title(page)).toHaveText('노트');
  await expect(list(page).locator('.note-item')).toHaveCount(3);
}

test('the list and the open note take turns, and back returns to the list saving the note', async ({ page }) => {
  await open(page);
  await expect(page.locator('.note-editor-empty')).toBeHidden();
  await expect(item(page, results).locator('.note-item-title')).toHaveCSS('font-size', '16px');
  await expect(item(page, results).locator('.note-item-snippet')).toHaveCSS('font-size', '14px');
  expect(await small(page, '.note-item', 52)).toEqual([]);

  // A note takes the list's place, its title ready to type.
  await item(page, reading).click();
  await expect(list(page)).toBeHidden();
  await expect(editor(page)).toBeVisible();
  await expect(noteTitle(page)).toBeFocused();
  await expect(noteTitle(page)).toHaveCSS('font-size', '20px');
  await expect(body(page)).toHaveCSS('font-size', '16px');
  await expect.poll(() => backListening(page)).toBe(true);

  // Back saves what was typed and shows the list again, the focus on the note.
  await body(page).fill('논문을 읽고 핵심 주장을 정리한다.\n참고문헌 정리 완료');
  await expect(editor(page).locator('.note-state')).toHaveText('저장하지 않은 변경');
  expect(await pressBack(page)).toBe('app');
  await expect(editor(page)).toHaveCount(0);
  await expect(list(page)).toBeVisible();
  await expect(item(page, reading)).toBeFocused();
  expect((await stored(page, reading.id))?.body_md).toBe('논문을 읽고 핵심 주장을 정리한다.\n참고문헌 정리 완료');
  await expect(title(page)).toHaveText('노트');

  // The ‹ of the note's head does the same.
  await item(page, results).click();
  await body(page).fill('초록에 넣을 수치: 정확도 93%');
  await toList(page).click();
  await expect(list(page)).toBeVisible();
  await expect(item(page, results)).toBeFocused();
  expect((await stored(page, results.id))?.body_md).toBe('초록에 넣을 수치: 정확도 93%');

  // From the list, back leaves the page for 오늘.
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
});

test('a long name to link to does not widen the page past the phone', async ({ page }) => {
  // On a 360 dp phone at a larger display size the search field's own width and a 연결 name as long
  // as a plan's step title must not push the page and 새 노트 past the screen (the emulator, Z5).
  const long = plannerTask({ id: id(3), title: '필요한 자료를 모으고 작업 환경을 갖춘 뒤 발표 개요와 초안을 정리하기' });
  // A 360 dp phone at a larger display size (the emulator's 358 CSS px).
  await page.setViewportSize({ width: 358, height: 796 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks: [...tasks, long], goals: [goal], projects: [plannerProject()], notes: [reading, results, lecture] });
  await page.goto('/');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '노트', exact: true }).click();
  await expect(title(page)).toHaveText('노트');
  await expect(page.locator('#planner-note-filter option', { hasText: long.title })).toHaveCount(1);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  const box = await page.getByRole('button', { name: '새 노트', exact: true }).boundingBox();
  expect(box && box.x + box.width).toBeLessThanOrEqual(358);
  const filter = await page.locator('#planner-note-filter').boundingBox();
  expect(filter && filter.x + filter.width).toBeLessThanOrEqual(358);
});

test('back asks before a new note without a title is dropped', async ({ page }) => {
  await open(page);
  await page.getByRole('button', { name: '새 노트', exact: true }).click();
  await expect(page.getByRole('region', { name: '새 노트', exact: true })).toBeVisible();
  await body(page).fill('제목 없이 적은 내용');
  // No keeps the note open with what was typed …
  expect(await pressBack(page)).toBe('app');
  await expect.poll(() => dialogMessages(page)).toEqual(['제목이 없어 저장할 수 없습니다. 이 노트에 쓴 내용을 버릴까요?']);
  await expect(body(page)).toHaveValue('제목 없이 적은 내용');
  await expect(list(page)).toBeHidden();
  // … yes drops it.
  await answerDialogs(page, 'ok');
  expect(await pressBack(page)).toBe('app');
  await expect(list(page)).toBeVisible();
  await expect(page.getByRole('button', { name: '새 노트', exact: true })).toBeFocused();
  expect(await plannerNoteState(page)).toHaveLength(3);
});

test('저장 stays at the top of a long note while it scrolls', async ({ page }) => {
  await open(page);
  await item(page, lecture).click();
  await expect(body(page)).toHaveValue(/^1\. 강의에서/);
  // The body grows with the note, so the page scrolls; the head with ‹ and 저장 stays under the status bar.
  await body(page).evaluate((area) => { area.style.height = area.scrollHeight + 'px'; });
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
  await body(page).press('End');
  await body(page).pressSequentially(' 끝');
  const head = (await page.locator('.note-editor-head').boundingBox())!;
  expect(head.y).toBeGreaterThanOrEqual(0);
  expect(head.y).toBeLessThan(1);
  expect(await small(page, '.note-editor-head button')).toEqual([]);
  await save(page).click();
  await expect(page.locator('.note-feedback')).toHaveText('노트를 저장했습니다.');
  expect((await stored(page, lecture.id))?.body_md).toMatch(/ 끝$/);
});

test('the search, the links and the AI switch are a thumb\'s size, and nothing is wider than the phone', async ({ page }) => {
  await open(page);
  expect(await small(page, '.notes-search, .notes-filter select, .notes-actions .button')).toEqual([]);
  await expect(page.getByRole('searchbox', { name: '노트 검색', exact: true })).toHaveCSS('font-size', '16px');
  expect(await wide(page)).toBeLessThanOrEqual(0);

  await item(page, reading).click();
  expect(await small(page, '.note-link, .note-link .text-button, .note-pick select, .note-pick .button, .note-allow, .note-usage summary')).toEqual([]);
  await expect(page.locator('.note-link-title')).toHaveText('발표 준비');
  // A link added and removed with the thumb-sized controls.
  await page.getByRole('combobox', { name: '연결할 항목', exact: true }).selectOption({ label: '자료 조사' });
  await page.getByRole('button', { name: '연결', exact: true }).click();
  await expect(page.locator('.note-link-title')).toHaveText(['발표 준비', '자료 조사']);
  await page.getByRole('button', { name: '할 일 발표 준비 연결 빼기', exact: true }).click();
  await expect(page.locator('.note-link-title')).toHaveText(['자료 조사']);
  await page.locator('.note-usage summary').click();
  await expect(page.getByText('이 노트를 AI에 보낸 적이 없습니다.')).toBeVisible();
  expect(await wide(page)).toBeLessThanOrEqual(0);
});
